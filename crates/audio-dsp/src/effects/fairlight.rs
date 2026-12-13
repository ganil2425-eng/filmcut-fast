//! DaVinci Fairlight-inspired basic-to-advanced audio effects:
//! * [`DialogueLeveler`] — automatic RMS/LUFS vocal loudness riding + soft noise gate + ceiling
//! * [`VoiceIsolation`] — real-time causal spectral-band speech separator & room rumble/hiss reducer
//! * [`TransientShaper`] — differential fast/slow envelope attack & sustain punch shaper
//! * [`TapeWarmth`] — analog magnetic tape saturation with head bump, HF roll-off & asymmetry
//! * [`MidSideSculpt`] — stereo Mid/Side equalizer with bass-mono crossover and side air shelf

use super::util::{DcBlock, OnePole, coef, lin_db};
use crate::biquad::{Biquad, Coeffs, FilterType};
use crate::{AudioEffect, ParamSpec, ParamValues, Smoothed, Unit, block_len, db_to_gain, flush32, param_plumbing};

const SM_MS: f32 = 20.0;

fn sm(v: f32, sr: f32) -> Smoothed {
    Smoothed::with_ms(v, sr, SM_MS)
}

#[inline]
fn soft_ceiling(x: f32) -> f32 {
    const KNEE: f32 = 0.85;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let excess = (ax - KNEE) / (1.0 - KNEE);
        x.signum() * (KNEE + (1.0 - KNEE) * excess.tanh())
    }
}

// ------------------------------------------------------------------------------- dialogue leveler

/// Broadcast-grade automatic dialogue loudness rider with gentle noise gating and soft ceiling.
pub struct DialogueLeveler {
    pv: ParamValues,
    sr: f32,
    env: f32,
    gate_env: f32,
    gain_smooth: f32,
    att_c: f32,
    rel_c: f32,
    gate_c: f32,
    mix: Smoothed,
}

impl DialogueLeveler {
    pub const PARAMS: &'static [ParamSpec] = &[
        ParamSpec::new("target", "Target Level", -36.0, -6.0, -16.0, Unit::Decibels),
        ParamSpec::new("max_gain", "Max Boost", 0.0, 24.0, 12.0, Unit::Decibels),
        ParamSpec::new("gate", "Noise Gate", -72.0, -24.0, -52.0, Unit::Decibels),
        ParamSpec::log("speed", "Ride Speed", 15.0, 500.0, 120.0, Unit::Milliseconds),
        ParamSpec::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ];

    pub fn new(sample_rate: f32, _channels: usize) -> Self {
        let mut s = DialogueLeveler {
            pv: ParamValues::new(Self::PARAMS),
            sr: sample_rate,
            env: 0.0,
            gate_env: 0.0,
            gain_smooth: 1.0,
            att_c: coef(15.0, sample_rate),
            rel_c: coef(120.0, sample_rate),
            gate_c: coef(35.0, sample_rate),
            mix: sm(1.0, sample_rate),
        };
        s.apply_params(true);
        s
    }

    fn apply_params(&mut self, snap: bool) {
        self.rel_c = coef(self.pv.v("speed"), self.sr);
        self.mix.set(self.pv.v("mix") / 100.0);
        if snap {
            self.mix.snap();
        }
    }
}

impl AudioEffect for DialogueLeveler {
    param_plumbing!("dialogue_leveler");
    fn reset(&mut self) {
        self.env = 0.0;
        self.gate_env = 0.0;
        self.gain_smooth = 1.0;
        self.mix.snap();
    }
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let n = block_len(channels);
        if n == 0 || channels.is_empty() {
            return;
        }
        let target_db = self.pv.v("target");
        let max_boost = self.pv.v("max_gain");
        let gate_db = self.pv.v("gate");
        let gain_c = self.rel_c;
        let gc = self.gate_c;

        for i in 0..n {
            let mut peak = 0.0f32;
            for ch in channels.iter() {
                peak = peak.max(ch[i].abs());
            }
            let c = if peak > self.env { self.att_c } else { self.rel_c };
            self.env = flush32(c * self.env + (1.0 - c) * peak);

            let env_db = lin_db(self.env.max(1e-7));
            let above_gate = ((env_db - gate_db) / 8.0).clamp(0.0, 1.0);
            self.gate_env = flush32(gc * self.gate_env + (1.0 - gc) * above_gate);

            let wanted_db = (target_db - env_db).clamp(-18.0, max_boost);
            let target_gain = if wanted_db >= 0.0 {
                1.0 + (db_to_gain(wanted_db) - 1.0) * self.gate_env
            } else {
                db_to_gain(wanted_db)
            };
            self.gain_smooth = flush32(gain_c * self.gain_smooth + (1.0 - gain_c) * target_gain);
            let dry_wet = self.mix.tick();

            for ch in channels.iter_mut() {
                let dry = ch[i];
                let wet = soft_ceiling(dry * self.gain_smooth);
                ch[i] = dry + (wet - dry) * dry_wet;
            }
        }
    }
}

// ------------------------------------------------------------------------------- voice isolation

/// Causal real-time dialogue isolator: attenuates rumble, room boxiness, hiss and between-word noise.
pub struct VoiceIsolation {
    pv: ParamValues,
    sr: f64,
    hp: Vec<Biquad>,
    lp: Vec<Biquad>,
    demud: Vec<Biquad>,
    presence: Vec<Biquad>,
    det_bp: Vec<Biquad>,
    hp_c: Coeffs,
    lp_c: Coeffs,
    demud_c: Coeffs,
    pres_c: Coeffs,
    det_c: Coeffs,
    speech_env: f32,
    floor_env: f32,
    gate_gain: f32,
    mix: Smoothed,
}

impl VoiceIsolation {
    pub const PARAMS: &'static [ParamSpec] = &[
        ParamSpec::new("amount", "Isolation", 0.0, 100.0, 75.0, Unit::Percent),
        ParamSpec::new("presence", "Voice Presence", 0.0, 100.0, 35.0, Unit::Percent),
        ParamSpec::log("low_cut", "Rumble Cut", 20.0, 220.0, 85.0, Unit::Hertz),
        ParamSpec::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ];

    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let ch = channels.max(1);
        let sr = sample_rate as f64;
        let mut s = VoiceIsolation {
            pv: ParamValues::new(Self::PARAMS),
            sr,
            hp: vec![Biquad::new(); ch],
            lp: vec![Biquad::new(); ch],
            demud: vec![Biquad::new(); ch],
            presence: vec![Biquad::new(); ch],
            det_bp: vec![Biquad::new(); ch],
            hp_c: Coeffs::IDENTITY,
            lp_c: Coeffs::IDENTITY,
            demud_c: Coeffs::IDENTITY,
            pres_c: Coeffs::IDENTITY,
            det_c: Coeffs::design(FilterType::BandPass, sr, 1300.0, 0.85, 0.0),
            speech_env: 0.0,
            floor_env: 1e-4,
            gate_gain: 1.0,
            mix: sm(1.0, sample_rate),
        };
        s.apply_params(true);
        s
    }

    fn apply_params(&mut self, snap: bool) {
        let amt = (self.pv.v("amount") / 100.0) as f64;
        let pres = (self.pv.v("presence") / 100.0) as f64;
        let cut = self.pv.v("low_cut") as f64;
        self.hp_c = Coeffs::design(FilterType::HighPass, self.sr, cut, 0.707, 0.0);
        let lp_hz = 17500.0 - amt * 6500.0;
        self.lp_c = Coeffs::design(FilterType::LowPass, self.sr, lp_hz, 0.707, 0.0);
        self.demud_c = Coeffs::design(FilterType::Peaking, self.sr, 260.0, 1.3, -3.5 * amt);
        self.pres_c = Coeffs::design(FilterType::Peaking, self.sr, 2800.0, 1.1, 5.5 * pres);
        self.mix.set(self.pv.v("mix") / 100.0);
        if snap {
            self.mix.snap();
        }
    }
}

impl AudioEffect for VoiceIsolation {
    param_plumbing!("voice_isolation");
    fn reset(&mut self) {
        for f in [&mut self.hp, &mut self.lp, &mut self.demud, &mut self.presence, &mut self.det_bp] {
            f.iter_mut().for_each(Biquad::reset);
        }
        self.speech_env = 0.0;
        self.floor_env = 1e-4;
        self.gate_gain = 1.0;
        self.mix.snap();
    }
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let n = block_len(channels);
        let nch = channels.len().min(self.hp.len());
        if n == 0 || nch == 0 {
            return;
        }
        let amt = self.pv.v("amount") / 100.0;
        let sr = self.sr as f32;
        let sp_att = coef(4.0, sr);
        let sp_rel = coef(90.0, sr);
        let fl_rise = coef(650.0, sr);
        let fl_fall = coef(35.0, sr);
        let g_att = coef(6.0, sr);
        let g_rel = coef(110.0, sr);

        for i in 0..n {
            let mut det = 0.0f32;
            for c in 0..nch {
                let sample = if channels[c][i].is_finite() { channels[c][i] } else { 0.0 };
                let d = self.det_bp[c].tick(&self.det_c, sample as f64).abs() as f32;
                if d.is_finite() { det = det.max(d); }
            }
            let sc = if det > self.speech_env { sp_att } else { sp_rel };
            self.speech_env = flush32(sc * self.speech_env + (1.0 - sc) * det);
            if !self.speech_env.is_finite() { self.speech_env = 0.0; }
            let fc = if det > self.floor_env { fl_rise } else { fl_fall };
            self.floor_env = (fc * self.floor_env + (1.0 - fc) * det).max(1e-5);
            if !self.floor_env.is_finite() { self.floor_env = 1e-4; }

            let snr = self.speech_env / (self.floor_env * 1.6);
            let open = ((snr - 1.0) / 1.5).clamp(0.0, 1.0);
            let min_floor = 1.0 - 0.88 * amt;
            let want_g = min_floor + (1.0 - min_floor) * open;
            let gc = if want_g > self.gate_gain { g_att } else { g_rel };
            self.gate_gain = flush32(gc * self.gate_gain + (1.0 - gc) * want_g);

            let dry_wet = self.mix.tick();
            for c in 0..nch {
                let dry = channels[c][i];
                let mut y = self.hp[c].tick(&self.hp_c, dry as f64);
                y = self.lp[c].tick(&self.lp_c, y);
                y = self.demud[c].tick(&self.demud_c, y);
                y = self.presence[c].tick(&self.pres_c, y);
                let wet = (y as f32) * self.gate_gain;
                channels[c][i] = dry + (wet - dry) * dry_wet;
            }
        }
    }
}

// ------------------------------------------------------------------------------ transient shaper

/// Differential dual-envelope punch shaper controlling attack snap and body sustain independently.
pub struct TransientShaper {
    pv: ParamValues,
    sr: f32,
    fast_env: f32,
    med_env: f32,
    slow_env: f32,
    gain_smooth: f32,
    out: Smoothed,
    mix: Smoothed,
}

impl TransientShaper {
    pub const PARAMS: &'static [ParamSpec] = &[
        ParamSpec::new("attack", "Attack", -100.0, 100.0, 25.0, Unit::Percent),
        ParamSpec::new("sustain", "Sustain", -100.0, 100.0, 0.0, Unit::Percent),
        ParamSpec::new("output", "Output Gain", -24.0, 12.0, 0.0, Unit::Decibels),
        ParamSpec::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ];

    pub fn new(sample_rate: f32, _channels: usize) -> Self {
        let mut s = TransientShaper {
            pv: ParamValues::new(Self::PARAMS),
            sr: sample_rate,
            fast_env: 0.0,
            med_env: 0.0,
            slow_env: 0.0,
            gain_smooth: 1.0,
            out: sm(1.0, sample_rate),
            mix: sm(1.0, sample_rate),
        };
        s.apply_params(true);
        s
    }

    fn apply_params(&mut self, snap: bool) {
        self.out.set(db_to_gain(self.pv.v("output")));
        self.mix.set(self.pv.v("mix") / 100.0);
        if snap {
            self.out.snap();
            self.mix.snap();
        }
    }
}

impl AudioEffect for TransientShaper {
    param_plumbing!("transient_shaper");
    fn reset(&mut self) {
        self.fast_env = 0.0;
        self.med_env = 0.0;
        self.slow_env = 0.0;
        self.gain_smooth = 1.0;
        self.out.snap();
        self.mix.snap();
    }
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let n = block_len(channels);
        if n == 0 || channels.is_empty() {
            return;
        }
        let att_amt = self.pv.v("attack") / 100.0;
        let sus_amt = self.pv.v("sustain") / 100.0;
        let f_a = coef(0.8, self.sr);
        let f_r = coef(18.0, self.sr);
        let m_a = coef(24.0, self.sr);
        let m_r = coef(110.0, self.sr);
        let s_a = coef(18.0, self.sr);
        let s_r = coef(260.0, self.sr);
        let g_c = coef(1.5, self.sr);

        for i in 0..n {
            let mut peak = 0.0f32;
            for ch in channels.iter() {
                peak = peak.max(ch[i].abs());
            }
            let fc = if peak > self.fast_env { f_a } else { f_r };
            let mc = if peak > self.med_env { m_a } else { m_r };
            let sc = if peak > self.slow_env { s_a } else { s_r };
            self.fast_env = flush32(fc * self.fast_env + (1.0 - fc) * peak);
            self.med_env = flush32(mc * self.med_env + (1.0 - mc) * peak);
            self.slow_env = flush32(sc * self.slow_env + (1.0 - sc) * peak);

            let trans = ((self.fast_env - self.med_env) / (self.fast_env + 1e-4)).clamp(0.0, 1.0);
            let sust = (1.0 - trans) * (self.slow_env / (self.slow_env + 0.015));
            let db_delta = trans * att_amt * 12.0 + sust * sus_amt * 12.0;
            let want_gain = db_to_gain(db_delta);
            self.gain_smooth = flush32(g_c * self.gain_smooth + (1.0 - g_c) * want_gain);

            let og = self.out.tick();
            let dw = self.mix.tick();
            for ch in channels.iter_mut() {
                let dry = ch[i];
                let wet = soft_ceiling(dry * self.gain_smooth * og);
                ch[i] = dry + (wet - dry) * dw;
            }
        }
    }
}

// ----------------------------------------------------------------------------------- tape warmth

/// Analog magnetic tape saturator with head-bump low shelf, even-harmonic bias, and HF roll-off.
pub struct TapeWarmth {
    pv: ParamValues,
    sr: f32,
    bump: Vec<Biquad>,
    bump_c: Coeffs,
    dc: Vec<DcBlock>,
    hf: Vec<OnePole>,
    drive: Smoothed,
    bias: Smoothed,
    out: Smoothed,
    mix: Smoothed,
}

impl TapeWarmth {
    pub const PARAMS: &'static [ParamSpec] = &[
        ParamSpec::new("drive", "Drive", 0.0, 24.0, 6.0, Unit::Decibels),
        ParamSpec::new("warmth", "Head Bump", -6.0, 9.0, 2.5, Unit::Decibels),
        ParamSpec::log("tone", "Tape Roll-Off", 3000.0, 20000.0, 14000.0, Unit::Hertz),
        ParamSpec::new("bias", "Asymmetry", -100.0, 100.0, 15.0, Unit::Percent),
        ParamSpec::new("output", "Output Gain", -24.0, 12.0, 0.0, Unit::Decibels),
        ParamSpec::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ];

    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let ch = channels.max(1);
        let mut s = TapeWarmth {
            pv: ParamValues::new(Self::PARAMS),
            sr: sample_rate,
            bump: vec![Biquad::new(); ch],
            bump_c: Coeffs::IDENTITY,
            dc: vec![DcBlock::default(); ch],
            hf: vec![OnePole::default(); ch],
            drive: sm(1.0, sample_rate),
            bias: sm(0.0, sample_rate),
            out: sm(1.0, sample_rate),
            mix: sm(1.0, sample_rate),
        };
        s.apply_params(true);
        s
    }

    fn apply_params(&mut self, snap: bool) {
        self.bump_c = Coeffs::design(FilterType::LowShelf, self.sr as f64, 95.0, 0.707, self.pv.v("warmth") as f64);
        self.drive.set(db_to_gain(self.pv.v("drive")));
        self.bias.set(0.25 * self.pv.v("bias") / 100.0);
        self.out.set(db_to_gain(self.pv.v("output")));
        self.mix.set(self.pv.v("mix") / 100.0);
        if snap {
            for s in [&mut self.drive, &mut self.bias, &mut self.out, &mut self.mix] {
                s.snap();
            }
        }
    }
}

impl AudioEffect for TapeWarmth {
    param_plumbing!("tape_warmth");
    fn reset(&mut self) {
        self.bump.iter_mut().for_each(Biquad::reset);
        self.dc.iter_mut().for_each(DcBlock::reset);
        self.hf.iter_mut().for_each(OnePole::reset);
        for s in [&mut self.drive, &mut self.bias, &mut self.out, &mut self.mix] {
            s.snap();
        }
    }
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let n = block_len(channels);
        let nch = channels.len().min(self.bump.len());
        if n == 0 || nch == 0 {
            return;
        }
        let a_hf = OnePole::alpha(self.pv.v("tone"), self.sr);
        let dc_r = DcBlock::r(self.sr);

        for i in 0..n {
            let drv = self.drive.tick();
            let bs = self.bias.tick();
            let og = self.out.tick();
            let dw = self.mix.tick();
            let norm = 1.0 / drv.sqrt().max(1.0);
            for c in 0..nch {
                let dry = channels[c][i];
                let bumped = self.bump[c].tick(&self.bump_c, dry as f64) as f32;
                let sat = ((bumped * drv + bs).tanh() - bs.tanh()) * norm;
                let cleaned = self.dc[c].tick(dc_r, sat);
                let wet = self.hf[c].lp(a_hf, cleaned) * og;
                channels[c][i] = dry + (wet - dry) * dw;
            }
        }
    }
}

// ------------------------------------------------------------------------------- mid-side sculpt

/// Stereo Mid/Side processor with clean mono-bass crossover and Side air presence shelf.
pub struct MidSideSculpt {
    pv: ParamValues,
    sr: f64,
    side_hp: [Biquad; 2],
    side_hp_c: Coeffs,
    side_air: Biquad,
    side_air_c: Coeffs,
    mid_g: Smoothed,
    side_g: Smoothed,
    mix: Smoothed,
}

impl MidSideSculpt {
    pub const PARAMS: &'static [ParamSpec] = &[
        ParamSpec::new("mid_db", "Center (Mid)", -12.0, 12.0, 0.0, Unit::Decibels),
        ParamSpec::new("side_db", "Stereo (Side)", -24.0, 12.0, 0.0, Unit::Decibels),
        ParamSpec::log("bass_mono_hz", "Mono Bass Below", 20.0, 300.0, 120.0, Unit::Hertz),
        ParamSpec::new("air_db", "Side Air (6 kHz+)", -12.0, 12.0, 1.5, Unit::Decibels),
        ParamSpec::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ];

    pub fn new(sample_rate: f32, _channels: usize) -> Self {
        let mut s = MidSideSculpt {
            pv: ParamValues::new(Self::PARAMS),
            sr: sample_rate as f64,
            side_hp: [Biquad::new(), Biquad::new()],
            side_hp_c: Coeffs::IDENTITY,
            side_air: Biquad::new(),
            side_air_c: Coeffs::IDENTITY,
            mid_g: sm(1.0, sample_rate),
            side_g: sm(1.0, sample_rate),
            mix: sm(1.0, sample_rate),
        };
        s.apply_params(true);
        s
    }

    fn apply_params(&mut self, snap: bool) {
        self.side_hp_c = Coeffs::design(FilterType::HighPass, self.sr, self.pv.v("bass_mono_hz") as f64, 0.707, 0.0);
        self.side_air_c = Coeffs::design(FilterType::HighShelf, self.sr, 6000.0, 0.707, self.pv.v("air_db") as f64);
        self.mid_g.set(db_to_gain(self.pv.v("mid_db")));
        self.side_g.set(db_to_gain(self.pv.v("side_db")));
        self.mix.set(self.pv.v("mix") / 100.0);
        if snap {
            for s in [&mut self.mid_g, &mut self.side_g, &mut self.mix] {
                s.snap();
            }
        }
    }
}

impl AudioEffect for MidSideSculpt {
    param_plumbing!("mid_side_sculpt");
    fn reset(&mut self) {
        self.side_hp.iter_mut().for_each(Biquad::reset);
        self.side_air.reset();
        for s in [&mut self.mid_g, &mut self.side_g, &mut self.mix] {
            s.snap();
        }
    }
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let n = block_len(channels);
        if n == 0 || channels.is_empty() {
            return;
        }
        if channels.len() < 2 {
            for i in 0..n {
                let mg = self.mid_g.tick();
                let _ = self.side_g.tick();
                let dw = self.mix.tick();
                let dry = channels[0][i];
                channels[0][i] = dry + (dry * mg - dry) * dw;
            }
            return;
        }
        let (a, b) = channels.split_at_mut(1);
        let (l, r) = (&mut a[0], &mut b[0]);
        for i in 0..n {
            let mg = self.mid_g.tick();
            let sg = self.side_g.tick();
            let dw = self.mix.tick();
            let (dl, dr) = (l[i], r[i]);
            let mid = 0.5 * (dl + dr) * mg;
            let side_raw = 0.5 * (dl - dr) as f64;
            let side_hp1 = self.side_hp[0].tick(&self.side_hp_c, side_raw);
            let side_hp = self.side_hp[1].tick(&self.side_hp_c, side_hp1);
            let side = self.side_air.tick(&self.side_air_c, side_hp) as f32 * sg;
            l[i] = dl + ((mid + side) - dl) * dw;
            r[i] = dr + ((mid - side) - dr) * dw;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    const SR: f32 = 48000.0;

    #[test]
    fn fairlight_dry_zero_is_identity() {
        let x = sine(440.0, 0.3, SR as f64, 4096, 0.0);
        for id in ["dialogue_leveler", "voice_isolation", "transient_shaper", "tape_warmth", "mid_side_sculpt"] {
            let mut fx = crate::create_effect(id, SR, 2).expect("registered");
            assert!(fx.set_param("mix", 0.0));
            fx.reset();
            let (mut l, mut r) = (x.clone(), x.clone());
            fx.process(&mut [&mut l, &mut r]);
            let diff = l.iter().zip(&x).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(diff < 1e-6, "{id} dry identity drift {diff}");
        }
    }

    #[test]
    fn dialogue_leveler_boosts_quiet_speech() {
        let mut fx = DialogueLeveler::new(SR, 2);
        let quiet = sine(1000.0, 0.02, SR as f64, 24000, 0.0);
        let (mut l, mut r) = (quiet.clone(), quiet.clone());
        fx.process(&mut [&mut l, &mut r]);
        let rms_in = (quiet[12000..].iter().map(|v| v * v).sum::<f32>() / 12000.0).sqrt();
        let rms_out = (l[12000..].iter().map(|v| v * v).sum::<f32>() / 12000.0).sqrt();
        assert!(rms_out > rms_in * 2.5, "rms_out={rms_out} vs rms_in={rms_in}");
    }

    #[test]
    fn mid_side_sculpt_makes_bass_mono() {
        let mut fx = MidSideSculpt::new(SR, 2);
        fx.set_param("bass_mono_hz", 150.0);
        fx.reset();
        let n = 24000;
        let sub_l = sine(60.0, 0.4, SR as f64, n, 0.0);
        let mut l = sub_l.clone();
        let mut r = vec![0.0f32; n];
        fx.process(&mut [&mut l, &mut r]);
        let diff = l[n / 2..].iter().zip(&r[n / 2..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(diff < 0.06, "60 Hz side leakage too high: {diff}");
    }
}
