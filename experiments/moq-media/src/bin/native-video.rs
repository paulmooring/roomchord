//! Gate 3 synthetic chart source and decode-only observer.
use anyhow::{Context, Result, ensure};
use moq_media_smoke::{game_audio, native_voice::epoch_ms};
use moq_mux::catalog::{self, Stream};
use moq_video::{Frame, FrameRate, I420, Size, Surface, decode, encode};
use serde::Deserialize;
use serde_json::json;
use std::io::Read;
use std::time::{Duration, Instant};
use tokio::time::MissedTickBehavior;

#[derive(Deserialize)]
struct Config {
    run: String,
    publish: bool,
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u64,
    #[serde(default)]
    audio: Vec<usize>,
    #[serde(default)]
    frames_stdin: bool,
    #[serde(default)]
    high_motion: bool,
    #[serde(default)]
    audio_only: bool,
    #[serde(default)]
    epoch: f64,
    disable: Option<f64>,
    restart: Option<f64>,
}

// 24-bit frame counter and 32-bit millisecond timestamp, low bits first.
// Each bit occupies a 16x16 cell. Moving high-contrast tiled chart below.
fn chart(size: Size, id: u32, time: f64, backgrounds: &[Vec<u8>]) -> Result<Surface> {
    let w = size.width as usize;
    let h = size.height as usize;
    let phase = if backgrounds.len() == 7 {
        (id / 2 % 7) as usize
    } else {
        id as usize % backgrounds.len()
    };
    let mut data = backgrounds[phase].clone();
    let stamp = time as u64 as u32;
    for bit in 0..56 {
        let value = if bit < 24 {
            (id >> bit) & 1
        } else {
            (stamp >> (bit - 24)) & 1
        };
        for y in 0..16 {
            data[y * w + bit * 16..y * w + (bit + 1) * 16].fill(if value == 1 { 235 } else { 16 });
        }
    }
    let x = (id as usize * 13) % (w - 160);
    let y = 32 + (id as usize * 7) % (h - 192);
    for row in y..y + 160 {
        data[row * w + x..row * w + x + 160].fill(235);
    }
    Ok(Surface::I420(I420::new(size, data)?))
}

fn backgrounds(size: Size, high_motion: bool) -> Result<Vec<Vec<u8>>> {
    let w = size.width as usize;
    let h = size.height as usize;
    (0..if high_motion { 31 } else { 7 })
        .map(|phase| {
            let mut data = vec![128; I420::len(size)?];
            if high_motion {
                // Moving triangular gradient with independently changing 8px noise tiles.
                for (y, row) in data[..w * h].chunks_exact_mut(w).enumerate() {
                    for (x, tile) in row.chunks_mut(8).enumerate() {
                        let gradient = (x * 3 + y / 4 + phase * 13) % 256;
                        let gradient = gradient.min(255 - gradient);
                        let mut seed = (x as u32).wrapping_mul(73856093)
                            ^ ((y / 8) as u32).wrapping_mul(19349663)
                            ^ (phase as u32).wrapping_mul(83492791);
                        seed ^= seed >> 13;
                        seed = seed.wrapping_mul(1274126177);
                        let noise = if (x / 16 + y / 128) % 3 == 0 {
                            (seed % 96) as usize
                        } else {
                            0
                        };
                        tile.fill((32 + gradient + noise) as u8);
                    }
                }
                return Ok(data);
            }
            for (y, row) in data[..w * h].chunks_exact_mut(w).enumerate() {
                for (x, tile) in row.chunks_mut(32).enumerate() {
                    let v = ((x * 17 + (y / 32) * 31 + phase) % 7) as u8;
                    tile.fill(32 + v * 30);
                }
            }
            Ok(data)
        })
        .collect()
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    let cfg: Config = serde_json::from_str(&std::env::args().nth(1).context("config")?)?;
    ensure!(
        !cfg.run.is_empty()
            && cfg
                .run
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "run"
    );
    ensure!(
        cfg.width >= 896
            && cfg.height > 192
            && cfg.width.is_multiple_of(2)
            && cfg.height.is_multiple_of(2)
            && matches!(cfg.fps, 30 | 60)
            && cfg.bitrate > 0,
        "geometry"
    );
    let origin = moq_tokio::origin::spawn();
    let path = format!("spike/{}/video.hang", cfg.run);
    let mut tls = moq_tokio::connect::Config::default();
    tls.tls.root = vec!["certs/localhost.pem".into()];
    tls.tls.system_roots = Some(false);
    tls.websocket.enabled = Some(false);
    tls.timeout = Some("6s".parse()?);
    let started = epoch_ms();
    println!("{}", json!({"kind":"start","time":started}));
    let connection = tls
        .init(Default::default())?
        .with_publisher(&origin)
        .with_subscriber(moq_tokio::origin::spawn())
        .with_reconnect(false)
        .connect("https://127.0.0.1:4443".parse::<url::Url>()?)
        .await?;
    println!(
        "{}",
        json!({"kind":"connection","transport":format!("{:?}",connection.transport()),"protocol":connection.version().map(|v|v.to_string())})
    );
    ensure!(
        cfg.audio.iter().all(|s| *s < game_audio::SOURCES.len()),
        "audio source"
    );
    for &source in &cfg.audio {
        let origin = origin.clone();
        let connection = connection.clone();
        let run = cfg.run.clone();
        let (publish, epoch, disable, restart) = (cfg.publish, cfg.epoch, cfg.disable, cfg.restart);
        tokio::spawn(async move {
            let result = if publish {
                game_audio::publish(&origin, &run, source, epoch, disable, restart).await
            } else {
                game_audio::watch(&connection, &run, source).await
            };
            if let Err(error) = result {
                println!(
                    "{}",
                    json!({"kind":"audio_error","source":game_audio::SOURCES[source],"time":epoch_ms(),"error":format!("{error:#}")})
                );
            }
        });
    }
    if cfg.audio_only {
        std::future::pending::<()>().await;
    }
    if cfg.publish {
        let route = origin.route(path, Default::default())?;
        let mut broadcast = route.broadcast().clone();
        let catalog = catalog::Producer::new(&mut broadcast, catalog::Config::default())?;
        let mut config = encode::Config::new(cfg.width, cfg.height, FrameRate::new(cfg.fps, 1)?);
        config.bitrate = Some(moq_net::bandwidth::Rate::from_bps(cfg.bitrate));
        config.join = Duration::from_secs(1);
        let rendition = config.probe().await?;
        println!("{}", json!({"kind":"catalog","catalog":rendition}));
        let track = broadcast
            .create_track(
                "video/main",
                catalog.track_info(hang::catalog::PRIORITY.video),
            )
            .context("track")?;
        let mut publisher = encode::Publisher::new(
            track,
            catalog.reserve().with_interval(config.join),
            rendition,
        )?;
        let mut encoder = encode::Sink::open(&config).await?;
        println!(
            "{}",
            json!({"kind":"backend","name":encoder.name(),"applied":format!("{:?}",encoder.applied())})
        );
        let mut tick = tokio::time::interval(Duration::from_secs_f64(1. / cfg.fps as f64));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let backgrounds = if cfg.frames_stdin {
            Vec::new()
        } else {
            backgrounds(config.size(), cfg.high_motion)?
        };
        let mut stdin = std::io::stdin().lock();
        let base = Instant::now();
        let mut bytes = 0;
        let mut frames = 0;
        let mut last_report = Instant::now();
        let mut previous_id = None;
        let mut last_published_ms = None;
        loop {
            let frame = if cfg.frames_stdin {
                let mut data = vec![0; I420::len(config.size())?];
                match stdin.read_exact(&mut data) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                        println!(
                            "{}",
                            json!({"kind":"end","time":epoch_ms(),"bytes":bytes,"frames":frames,"last_published_ms":last_published_ms})
                        );
                        break;
                    }
                    Err(e) => return Err(e.into()),
                }
                Frame::new(
                    catalog.timestamp(None)?,
                    Surface::I420(I420::new(config.size(), data)?),
                )
            } else {
                tick.tick().await;
                let time = epoch_ms();
                let id = (base.elapsed().as_secs_f64() * cfg.fps as f64).round() as u32;
                if previous_id == Some(id) {
                    continue;
                }
                previous_id = Some(id);
                println!("{}", json!({"kind":"sent","id":id,"time":time}));
                Frame::new(
                    catalog.timestamp(None)?,
                    chart(config.size(), id, time, &backgrounds)?,
                )
            };
            encoder.encode(frame).await?;
            while let Some(encoded) = encoder.receive()? {
                bytes += encoded.payload.len();
                frames += 1;
                publisher.publish(&encoded)?;
                last_published_ms = Some(epoch_ms());
            }
            if last_report.elapsed() >= Duration::from_secs(1) {
                last_report = Instant::now();
                println!(
                    "{}",
                    json!({"kind":"stats","time":epoch_ms(),"bytes":bytes,"frames":frames})
                );
            }
        }
    } else {
        let broadcast = connection.consume_broadcast(path.as_str())?;
        let mut catalog =
            catalog::Consumer::<()>::new(&broadcast, catalog::CatalogFormat::Hang).await?;
        let (name, rendition) = loop {
            let snapshot = catalog.next().await?.context("catalog ended")?;
            if let Some((name, video)) = snapshot.value.video.renditions.iter().next() {
                break (name.clone(), video.clone());
            }
        };
        println!("{}", json!({"kind":"catalog","catalog":rendition}));
        let mut options = decode::Options::default();
        options.decoder.output = moq_video::Output::Cpu;
        options.delay.max = Some(Duration::from_millis(100));
        let mut decoder = decode::Consumer::new(&broadcast, &rendition, name, options).await?;
        while let Some(read) = decoder.read().await? {
            if let decode::Read::Frame(frame) = read {
                let now = epoch_ms();
                let pixels = frame.surface.to_i420()?;
                let width = pixels.width() as usize;
                ensure!(
                    width >= 896 && pixels.height() > 8,
                    "decoded chart dimensions"
                );
                let mut id = 0u32;
                let mut stamp = 0u32;
                for bit in 0..56 {
                    let on = u32::from(pixels.y()[8 * width + bit * 16 + 8] > 128);
                    if bit < 24 {
                        id |= on << bit;
                    } else {
                        stamp |= on << (bit - 24);
                    }
                }
                println!(
                    "{}",
                    json!({"kind":"decoded","time":now,"id":id,"stamp":stamp,"width":width,"height":pixels.height()})
                );
            } else {
                println!("{}", json!({"kind":"gap","time":epoch_ms()}));
            }
        }
    }
    Ok(())
}
