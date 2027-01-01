//! Synthetic voice transport probe. PCM and encoded bytes stay in this module.
use anyhow::{Context, Result, ensure};
use moq_audio::{Format, Frame, Layout, decode, encode};
use moq_mux::catalog::{self, Stream};
use serde::{Deserialize, Serialize};
use std::{
    f64::consts::TAU,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;

const RATE: usize = 48_000;
const CHUNK: usize = 960;
const BANDS: [usize; 3] = [400, 2200, 4000];

pub fn epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        * 1000.0
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub url: String,
    pub trust: String,
    pub run: String,
    pub peer: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Select { source: u8 },
    Gate { open: bool },
    Stop,
}

#[derive(Debug, Serialize)]
pub struct Event {
    pub kind: &'static str,
    pub time: f64,
    pub id: Option<usize>,
    pub source: u8,
    pub confidence: Option<[f64; 3]>,
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub started: f64,
    pub now: f64,
    pub transport: String,
    pub protocol: String,
    pub source: u8,
    pub gate: bool,
    pub received_bytes: u64,
    pub events: Vec<Event>,
}

pub struct Source {
    frame: usize,
    seed: u32,
    peer: usize,
}
impl Source {
    pub fn new(peer: usize) -> Self {
        Self {
            frame: 0,
            seed: 12345 + peer as u32,
            peer,
        }
    }

    pub fn chunk(&mut self, source: u8) -> Vec<f32> {
        (0..CHUNK)
            .map(|_| {
                let pos = self.frame % (RATE / 2);
                let id = self.frame / (RATE / 2) * 2 + self.peer;
                self.frame += 1;
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let mut sample = (self.seed as f64 / 4294967296.0 - 0.5) * 0.045;
                if pos < 3600 {
                    let t = pos as f64 / RATE as f64;
                    let envelope = 1.0f64.min(t / 0.003).min((0.075 - t) / 0.003);
                    for (j, band) in BANDS.iter().enumerate() {
                        let f = band + 100 * ((id >> (j * 4)) & 15);
                        sample += envelope * 0.27 * (TAU * f as f64 * t).sin();
                    }
                }
                (sample * if source == 0 { 1.0 } else { 0.8 }) as f32
            })
            .collect()
    }
}

/// Measurement-only port of S2's numbered pulse detector.
#[derive(Default)]
struct Detector {
    frame: usize,
    onset: Option<usize>,
    time: f64,
    samples: Vec<f64>,
}
impl Detector {
    fn read(&mut self, pcm: &[f32], now: f64) -> Vec<Event> {
        let mut events = Vec::new();
        for &sample in pcm {
            let frame = self.frame;
            self.frame += 1;
            if self.onset.is_none_or(|last| frame - last > 8640) && sample.abs() > 0.13 {
                self.onset = Some(frame);
                self.time = now;
                self.samples.clear();
            }
            if self.onset.is_some_and(|last| frame - last >= 288) && self.samples.len() < 2160 {
                self.samples.push(sample as f64);
                if self.samples.len() == 2160 {
                    let mut id = 0;
                    let mut confidence = [0.; 3];
                    for (j, band) in BANDS.iter().enumerate() {
                        let mut powers: Vec<_> = (0..16)
                            .map(|digit| {
                                let coeff =
                                    2. * (TAU * (band + 100 * digit) as f64 / RATE as f64).cos();
                                let (mut a, mut b) = (0., 0.);
                                for sample in &self.samples {
                                    let next = sample + coeff * a - b;
                                    b = a;
                                    a = next;
                                }
                                (digit, a * a + b * b - coeff * a * b)
                            })
                            .collect();
                        powers.sort_by(|a, b| b.1.total_cmp(&a.1));
                        id |= powers[0].0 << (j * 4);
                        confidence[j] = powers[0].1 / powers[1].1.max(1e-12);
                    }
                    events.push(Event {
                        kind: "decoded",
                        time: self.time,
                        id: Some(id),
                        source: 0,
                        confidence: Some(confidence),
                    });
                }
            }
        }
        events
    }
}

pub async fn run(
    config: Config,
    mut commands: mpsc::Receiver<Command>,
    mut status: impl FnMut(Status),
) -> Result<()> {
    ensure!(
        matches!(config.peer.as_str(), "A" | "B"),
        "peer must be A or B"
    );
    ensure!(
        !config.run.is_empty()
            && config
                .run
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "invalid run"
    );
    let url: url::Url = config.url.parse()?;
    ensure!(
        url.scheme() == "https" && matches!(url.host_str(), Some("127.0.0.1" | "localhost")),
        "loopback WT required"
    );
    let started = epoch_ms();
    let origin = moq_tokio::origin::spawn();
    let route = origin.route(
        format!("spike/{}/{}.hang", config.run, config.peer),
        Default::default(),
    )?;
    let mut broadcast = route.broadcast().clone();
    let catalog = catalog::Producer::new(&mut broadcast, catalog::Config::default())?;
    let mut options = encode::Options::default();
    options.track = Some("audio/voice".into());
    options.config = encode::Config::new(48_000, Layout::Mono);
    options.config.bitrate = Some(moq_net::bandwidth::Rate::from_bps(32_000));
    // Continuous synthetic fixture, matching the S2 encoder without DTX.
    options.config.kind = None;
    let mut producer = encode::Producer::new(
        &broadcast,
        catalog,
        encode::Input::new(48_000, Layout::Mono),
        &options,
    )?;
    let mut tls = moq_tokio::connect::Config::default();
    tls.tls.root = vec![config.trust.into()];
    tls.tls.system_roots = Some(false);
    tls.websocket.enabled = Some(false);
    tls.timeout = Some("6s".parse()?);
    let connection = tls
        .init(Default::default())?
        .with_publisher(&origin)
        .with_subscriber(moq_tokio::origin::spawn())
        .with_reconnect(false)
        .connect(url)
        .await?;
    let transport = format!("{:?}", connection.transport().context("transport")?);
    let protocol = connection.version().context("protocol")?.to_string();
    let remote = if config.peer == "A" { "B" } else { "A" };
    let path = format!("spike/{}/{remote}.hang", config.run);
    let (tx, mut rx) = mpsc::channel(32);
    let subscriber_connection = connection.clone();
    let subscriber = tokio::spawn(async move {
        loop {
            let result: Result<()> = async {
                let broadcast = subscriber_connection.consume_broadcast(path.as_str())?;
                let mut catalog =
                    catalog::Consumer::<()>::new(&broadcast, catalog::CatalogFormat::Hang).await?;
                let rendition = loop {
                    let snapshot = catalog.next().await?.context("catalog ended")?;
                    if let Some(audio) = snapshot.value.audio.renditions.get("audio/voice") {
                        break audio.clone();
                    }
                };
                let mut options = decode::Options::default();
                options.output.format = Format::F32;
                options.output.sample_rate = Some(48_000);
                options.output.layout = Some(Layout::Mono);
                options.delay.max = Some(Duration::from_millis(100));
                let mut decoder =
                    decode::Consumer::new(&broadcast, &rendition, "audio/voice", options).await?;
                let mut detector = Detector::default();
                while let Some(read) = decoder.read().await? {
                    if let decode::Read::Frame(frame) = read {
                        let now = epoch_ms();
                        let pcm = Format::F32.as_interleaved_f32(&frame.data, 1)?;
                        let events = detector.read(&pcm, now);
                        tx.send((decoder.stats().bytes, events)).await?;
                    } else {
                        detector = Detector::default();
                    }
                }
                anyhow::bail!("audio ended")
            }
            .await;
            eprintln!("subscriber retry: {result:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let mut source = Source {
        frame: 0,
        seed: if remote == "B" { 12345 } else { 67890 },
        peer: usize::from(remote == "A"),
    };
    let mut source_id = 0;
    let mut gate = true;
    let mut events = Vec::new();
    let mut received_bytes = 0;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut report = tokio::time::interval(Duration::from_millis(510));
    report.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let result: Result<()> = async {
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let now = epoch_ms();
                    let frame = source.frame;
                    let pcm = source.chunk(source_id);
                    if frame.is_multiple_of(RATE / 2) {
                        events.push(Event { kind: if gate {"sent"} else {"suppressed"}, time: now, id: Some(frame / (RATE / 2) * 2 + source.peer), source: source_id, confidence: None });
                    }
                    if gate {
                        let data = Format::F32.from_interleaved_f32(&pcm, 1)?;
                        let timestamp = moq_net::Timestamp::from_micros(100_000 + frame as u64 * 1_000_000 / RATE as u64)?;
                        producer.write(&Frame::new(timestamp, data.into()))?;
                    }
                }
                cmd = commands.recv() => match cmd {
                    Some(Command::Select {source: selected}) if selected <= 1 => {
                        source_id = selected;
                        source.seed = if selected == 0 {12345} else {87654};
                        events.push(Event {kind:"select",time:epoch_ms(),id:None,source:source_id,confidence:None});
                    }
                    Some(Command::Gate {open}) if open != gate => {
                        if !open { producer.discontinuity()?; }
                        gate = open;
                        events.push(Event {kind:if open {"open"} else {"close"},time:epoch_ms(),id:None,source:source_id,confidence:None});
                    }
                    Some(Command::Stop) | None => break Ok(()),
                    _ => {}
                },
                Some((bytes, mut received)) = rx.recv() => {
                    received_bytes = bytes;
                    events.append(&mut received);
                }
                _ = report.tick() => status(Status {started,now:epoch_ms(),transport:transport.clone(),protocol:protocol.clone(),source:source_id,gate,received_bytes,events:std::mem::take(&mut events)}),
            }
        }
    }.await;
    subscriber.abort();
    let _ = tokio::time::timeout(Duration::from_secs(1), connection.close()).await;
    result
}
