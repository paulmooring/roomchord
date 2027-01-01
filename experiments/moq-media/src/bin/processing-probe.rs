//! Digital processing fixture, using the pinned upstream processor directly.
use anyhow::Result;
use moq_audio::{Layout, aec};
use serde_json::json;
use std::{f32::consts::TAU, time::Duration};

const RATE: usize = 48_000;
const BLOCK: usize = RATE / 100;
fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    (*seed as f64 / 4294967296.0 * 2. - 1.) as f32
}
fn impulse(i: usize) -> f32 {
    let p = i % (RATE / 2);
    if p >= 3600 {
        return 0.;
    }
    let t = p as f32 / RATE as f32;
    let envelope = 1.0f32.min(t / 0.003).min((0.075 - t) / 0.003);
    envelope
        * 0.2
        * [400., 2200., 4000.]
            .iter()
            .map(|f| (TAU * f * t).sin())
            .sum::<f32>()
}
fn db(samples: &[f32]) -> f64 {
    10. * (samples.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / samples.len() as f64)
        .max(1e-20)
        .log10()
}
fn peak(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s.abs()).fold(0., f32::max)
}
fn process(input: &[f32], reference: &[f32], ns: bool, agc: bool) -> Result<Vec<f32>> {
    let mut config = aec::Config::default();
    config.noise_suppression = ns;
    config.auto_gain = agc;
    let stream = aec::Stream::new(RATE as u32, Layout::Mono);
    let mut processor = aec::Processor::new(config, stream, stream)?;
    processor.set_stream_delay(Duration::from_millis(30))?;
    let mut output = input.to_vec();
    for (capture, render) in output
        .as_chunks_mut::<BLOCK>()
        .0
        .iter_mut()
        .zip(reference.as_chunks::<BLOCK>().0.iter())
    {
        processor.process_render(render)?;
        processor.process_capture(capture)?;
    }
    Ok(output)
}
// The wrapper's AGC flag uses GainController2::default(), whose adaptive
// digital controller is None. Probe the existing Sonora API with that
// controller explicitly enabled, using the identical input fixture.
fn adaptive_agc(input: &[f32]) -> Result<Vec<f32>> {
    use sonora::config::{AdaptiveDigital, GainController2};
    let config = sonora::Config {
        gain_controller2: Some(GainController2 {
            adaptive_digital: Some(AdaptiveDigital::default()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let stream = sonora::StreamConfig::new(RATE as u32, 1);
    let mut processor = sonora::AudioProcessing::builder()
        .capture_config(stream)
        .render_config(stream)
        .config(config)
        .build();
    let mut output = vec![0.; input.len()];
    for (capture, dest) in input
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .zip(output.as_chunks_mut::<BLOCK>().0.iter_mut())
    {
        processor.process_capture_f32_with_config(&[capture], &stream, &stream, &mut [dest])?;
    }
    Ok(output)
}
fn windows(samples: &[f32], quiet: bool) -> Vec<f32> {
    samples
        .as_chunks::<{ RATE / 2 }>()
        .0
        .iter()
        .skip(10)
        .flat_map(|chunk| {
            if quiet {
                &chunk[9600..22000]
            } else {
                &chunk[..7200]
            }
        })
        .copied()
        .collect()
}
fn minimum_pulse_peak(samples: &[f32]) -> f32 {
    samples
        .as_chunks::<{ RATE / 2 }>()
        .0
        .iter()
        .skip(10)
        .map(|chunk| peak(&chunk[..7200]))
        .fold(f32::INFINITY, f32::min)
}
// Projection onto the delayed reference, maximized over a fixed 0–40 ms
// processing-lag search. This is measurement, never fed back to the processor.
fn correlated(samples: &[f32], reference: &[f32]) -> f64 {
    let start = RATE * 6;
    let end = samples.len() - RATE;
    let mut max = 0.0f64;
    for lag in (0..=1920).step_by(1) {
        let (mut dot, mut energy) = (0., 0.);
        for i in (start..end).step_by(8) {
            if i % (RATE / 2) < 9600 {
                continue;
            }
            let r = reference[i - lag] as f64;
            dot += samples[i] as f64 * r;
            energy += r * r;
        }
        max = max.max(dot.abs() / energy.max(1e-20));
    }
    max
}
// F4: use recorded 48 kHz mono s16le PCM with the same S3 impulse and windows.
fn recorded_fixture(path: &str) -> Result<()> {
    let bytes = std::fs::read(path)?;
    let room: Vec<f32> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b) as f32 / 32768.)
        .collect();
    let n = RATE * 12;
    anyhow::ensure!(room.len() >= n, "need 12 seconds of recorded PCM");
    let input: Vec<_> = (0..n).map(|i| impulse(i) + 0.25 * room[i]).collect();
    let silence = vec![0.; n];
    let off = process(&input, &silence, false, false)?;
    let on = process(&input, &silence, true, false)?;
    let levels = [-12., 0., 12.];
    let mut agc = Vec::new();
    for level in levels {
        let scaled: Vec<_> = input
            .iter()
            .map(|s| s * 0.25 * 10.0f32.powf(level / 20.))
            .collect();
        let off = process(&scaled, &silence, false, false)?;
        let on = process(&scaled, &silence, false, true)?;
        agc.push(json!({"relativeDb":level,"inputPeak":peak(&scaled),"offDb":db(&windows(&off,false)),"onDb":db(&windows(&on,false)),"outputPeak":peak(&on),"minPulsePeak":minimum_pulse_peak(&on)}));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ns":{"offNoiseDb":db(&windows(&off,true)),"onNoiseDb":db(&windows(&on,true)),"reductionDb":db(&windows(&off,true))-db(&windows(&on,true)),"inputPeak":peak(&input),"outputPeak":peak(&on),"minPulsePeak":minimum_pulse_peak(&on)},
            "agc":agc,"seconds":12,"warmupSeconds":5,"roomMixGain":0.25
        }))?
    );
    Ok(())
}

fn main() -> Result<()> {
    if let Some(path) = std::env::args().nth(1) {
        return recorded_fixture(&path);
    }
    let n = RATE * 12;
    let silence = vec![0.; n];
    let mut seed = 12345;
    let input: Vec<_> = (0..n)
        .map(|i| impulse(i) + 0.025 * noise(&mut seed))
        .collect();
    let ns_off = process(&input, &silence, false, false)?;
    let ns_on = process(&input, &silence, true, false)?;
    let ns_off_db = db(&windows(&ns_off, true));
    let ns_on_db = db(&windows(&ns_on, true));
    let high: Vec<_> = (0..n).map(impulse).collect();
    let low: Vec<_> = high.iter().map(|v| v * 10.0f32.powf(-12. / 20.)).collect();
    let agc_off_high = process(&high, &silence, false, false)?;
    let agc_off_low = process(&low, &silence, false, false)?;
    let agc_on_high = process(&high, &silence, false, true)?;
    let agc_on_low = process(&low, &silence, false, true)?;
    let off_spread = db(&windows(&agc_off_high, false)) - db(&windows(&agc_off_low, false));
    let on_spread = db(&windows(&agc_on_high, false)) - db(&windows(&agc_on_low, false));
    let adaptive_high = adaptive_agc(&high)?;
    let adaptive_low = adaptive_agc(&low)?;
    let adaptive_spread = db(&windows(&adaptive_high, false)) - db(&windows(&adaptive_low, false));
    let far: Vec<_> = (0..n).map(|_| 0.2 * noise(&mut seed)).collect();
    let echo: Vec<_> = (0..n)
        .map(|i| impulse(i) * 0.6 + if i >= 1440 { far[i - 1440] * 0.6 } else { 0. })
        .collect();
    let aec_on = process(&echo, &far, false, false)?;
    let delayed: Vec<_> = (0..n)
        .map(|i| if i >= 1440 { far[i - 1440] } else { 0. })
        .collect();
    let before = correlated(&echo, &delayed);
    let after = correlated(&aec_on, &delayed);
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "fixture":{"rate":RATE,"seconds":12,"warmupSeconds":5,"echoDelayMs":30,"noiseSeed":12345},
            "ns":{"offNoiseDb":ns_off_db,"onNoiseDb":ns_on_db,"reductionDb":ns_off_db-ns_on_db,"onPulsePeak":peak(&windows(&ns_on,false)),"offPulsePeak":peak(&windows(&ns_off,false)),"outputPeak":peak(&ns_on),"minPulsePeak":minimum_pulse_peak(&ns_on)},
            "agc":{"offSpreadDb":off_spread,"onSpreadDb":on_spread,"reductionDb":off_spread-on_spread,"onLowPulsePeak":peak(&windows(&agc_on_low,false)),"onHighPulsePeak":peak(&windows(&agc_on_high,false)),"outputPeak":peak(&agc_on_high).max(peak(&agc_on_low)),"minLowPulsePeak":minimum_pulse_peak(&agc_on_low),"minHighPulsePeak":minimum_pulse_peak(&agc_on_high)},
            "agcAdaptiveDiagnostic":{"onSpreadDb":adaptive_spread,"reductionDb":12.-adaptive_spread,"onHighPulsePeak":peak(&windows(&adaptive_high,false)),"onLowPulsePeak":peak(&windows(&adaptive_low,false)),"outputPeak":peak(&adaptive_high).max(peak(&adaptive_low)),"minLowPulsePeak":minimum_pulse_peak(&adaptive_low),"minHighPulsePeak":minimum_pulse_peak(&adaptive_high)},
            "aec":{"offProjection":before,"onProjection":after,"reductionDb":20.*(before/after.max(1e-20)).log10(),"onPulsePeak":peak(&windows(&aec_on,false)),"offPulsePeak":peak(&windows(&echo,false)),"outputPeak":peak(&aec_on),"minPulsePeak":minimum_pulse_peak(&aec_on)}
        }))?
    );
    Ok(())
}
