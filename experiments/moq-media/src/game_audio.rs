//! Gate 4 synthetic stereo sources and decode-detector instrumentation.
use crate::native_voice::epoch_ms;
use anyhow::{Context, Result, ensure};
use moq_audio::{Format, Frame, Layout, decode, encode};
use moq_mux::catalog::{self, Stream};
use serde_json::json;
use std::{f64::consts::TAU, time::Duration};
use tokio::time::MissedTickBehavior;

const N: usize = 960;
const RATE: u32 = 48_000;
const CARRIERS: [usize; 3] = [400, 800, 1200];
const DIGITS: [usize; 3] = [1800, 3600, 5400];
pub const SOURCES: [&str; 3] = ["game", "unrelated", "mic"];

fn path(run: &str, source: usize) -> String {
    format!("spike/{run}/{}.hang", SOURCES[source])
}

fn fixture(source: usize, tick: usize) -> Vec<f32> {
    let id = tick / 25;
    let pulse = tick % 25 < 5;
    let mut seed = (tick as u32)
        .wrapping_mul(7193)
        .wrapping_add(source as u32 + 1);
    let mut result = Vec::with_capacity(N * 2);
    for i in 0..N {
        let t = (tick * N + i) as f64 / RATE as f64;
        let code = if pulse {
            0.35 * (TAU * CARRIERS[source] as f64 * t).sin()
                + DIGITS
                    .iter()
                    .enumerate()
                    .map(|(j, base)| {
                        let freq = base + 100 * ((id >> (4 * j)) & 15);
                        0.15 * (TAU * freq as f64 * t).sin()
                    })
                    .sum::<f64>()
        } else {
            0.
        };
        // Independent stereo background, away from the marker bins.
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = (seed as f64 / 4294967296. - 0.5) * 0.001;
        result.push((code + 0.025 * (TAU * 7450. * t).sin() + noise) as f32);
        result.push((code * 0.8 + 0.025 * (TAU * 7850. * t).sin() - noise) as f32);
    }
    result
}

fn amplitude(samples: &[f32], frequency: usize) -> f64 {
    let coeff = 2. * (TAU * frequency as f64 / RATE as f64).cos();
    let (mut a, mut b) = (0., 0.);
    for &sample in samples {
        let next = sample as f64 + coeff * a - b;
        b = a;
        a = next;
    }
    2. * (a * a + b * b - coeff * a * b).max(0.).sqrt() / samples.len() as f64
}

pub async fn publish(
    origin: &moq_net::origin::Producer,
    run: &str,
    source: usize,
    epoch: f64,
    disable: Option<f64>,
    restart: Option<f64>,
) -> Result<()> {
    let mut active: Option<(moq_net::origin::Route, encode::Producer)> = None;
    let base = tokio::time::Instant::now()
        + Duration::from_secs_f64(((epoch - epoch_ms()) / 1000.).max(0.));
    ensure!(
        epoch > 0. && epoch_ms() < epoch,
        "future source epoch required"
    );
    let mut ticker = tokio::time::interval_at(base, Duration::from_millis(20));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let deadline = ticker.tick().await;
        let now = epoch_ms();
        let tick = (deadline.duration_since(base).as_millis() / 20) as usize;
        let enabled = disable.is_none_or(|d| now < d) || restart.is_some_and(|r| now >= r);
        if !enabled {
            if let Some((route, producer)) = active.take() {
                drop(producer);
                route.broadcast().close();
                println!(
                    "{}",
                    json!({"kind":"disabled","source":SOURCES[source],"time":now})
                );
            }
            continue;
        }
        if active.is_none() {
            let route = origin.route(path(run, source), Default::default())?;
            let mut broadcast = route.broadcast().clone();
            let catalog = catalog::Producer::new(&mut broadcast, catalog::Config::default())?;
            let mut options = encode::Options::default();
            options.track = Some("audio/main".into());
            options.config = encode::Config::new(RATE, Layout::Stereo);
            options.config.bitrate = Some(moq_net::bandwidth::Rate::from_bps(128_000));
            let producer = encode::Producer::new(
                &broadcast,
                catalog.clone(),
                encode::Input::new(RATE, Layout::Stereo),
                &options,
            )?;
            println!(
                "{}",
                json!({"kind":"audio_catalog","time":now,"source":SOURCES[source],"catalog":catalog.snapshot().audio,"config":format!("{:?}",options.config)})
            );
            active = Some((route, producer));
        }
        let (_, producer) = active.as_mut().context("producer")?;
        let pcm = fixture(source, tick);
        let stamp = moq_net::Timestamp::from_micros(100_000 + tick as u64 * 20_000)?;
        producer.write(&Frame::new(
            stamp,
            Format::F32.from_interleaved_f32(&pcm, 2)?.into(),
        ))?;
        if tick.is_multiple_of(25) {
            println!(
                "{}",
                json!({"kind":"pulse","source":SOURCES[source],"id":tick/25,"time":epoch + tick as f64*20.,"actual":now})
            );
        }
    }
}

pub async fn watch(connection: &moq_tokio::Connection, run: &str, source: usize) -> Result<()> {
    let broadcast = connection.consume_broadcast(path(run, source).as_str())?;
    let mut catalog =
        catalog::Consumer::<()>::new(&broadcast, catalog::CatalogFormat::Hang).await?;
    let rendition = loop {
        let snapshot = catalog.next().await?.context("catalog ended")?;
        if let Some(audio) = snapshot.value.audio.renditions.get("audio/main") {
            break audio.clone();
        }
    };
    println!(
        "{}",
        json!({"kind":"audio_subscription","source":SOURCES[source],"catalog":rendition})
    );
    let mut options = decode::Options::default();
    options.output.format = Format::F32;
    options.output.sample_rate = Some(RATE);
    options.output.layout = Some(Layout::Stereo);
    options.delay.max = Some(Duration::from_millis(100));
    let mut decoder = decode::Consumer::new(&broadcast, &rendition, "audio/main", options).await?;
    let mut onset = None;
    let mut last_id = None;
    let mut silence = 0;
    while let Some(read) = decoder.read().await? {
        if let decode::Read::Frame(frame) = read {
            let now = epoch_ms();
            let pcm = Format::F32.as_interleaved_f32(&frame.data, 2)?;
            ensure!(pcm.len().is_multiple_of(2), "stereo sample alignment");
            let left: Vec<_> = pcm.iter().step_by(2).copied().collect();
            let right: Vec<_> = pcm.iter().skip(1).step_by(2).copied().collect();
            let levels = CARRIERS.map(|f| amplitude(&left, f).max(amplitude(&right, f)));
            let stats = decoder.stats();
            println!(
                "{}",
                json!({"kind":"audio_frame","time":now,"source":SOURCES[source],"levels":levels,"bytes":stats.bytes,"packets":stats.frames,"errors":stats.errors,"samples":left.len()})
            );
            if levels[source] < 0.08 {
                silence += 1;
                if silence >= 3 {
                    onset = None;
                    last_id = None;
                }
                continue;
            }
            silence = 0;
            let first = *onset.get_or_insert(now);
            if last_id.is_some() {
                continue;
            }
            let mut id = 0;
            let mut confident = true;
            for (j, base) in DIGITS.iter().enumerate() {
                let mut candidates: Vec<_> = (0..16)
                    .map(|n| (n, amplitude(&left, base + 100 * n)))
                    .collect();
                candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
                id |= candidates[0].0 << (4 * j);
                confident &= candidates[0].1 > 0.035 && candidates[0].1 > 2. * candidates[1].1;
            }
            if confident {
                last_id = Some(id);
                println!(
                    "{}",
                    json!({"kind":"impulse","time":first,"confirmed":now,"source":SOURCES[source],"id":id})
                );
            }
        }
    }
    println!(
        "{}",
        json!({"kind":"audio_end","source":SOURCES[source],"time":epoch_ms(),"bytes":decoder.stats().bytes})
    );
    Ok(())
}
