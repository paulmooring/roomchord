//! Publish-only S3 fixture and multi-subscription observer for S7.
use anyhow::{Context, Result, ensure};
use moq_audio::{Format, Frame, Layout, decode, encode};
use moq_media_smoke::native_voice::{Source, epoch_ms};
use moq_mux::catalog::{self, Stream};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    url: String,
    publish: Vec<String>,
    subscribe: Vec<String>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let config: Config = serde_json::from_str(&std::env::args().nth(1).context("JSON config")?)?;
    let url: url::Url = config.url.parse()?;
    ensure!(
        url.scheme() == "https" && url.host_str() == Some("127.0.0.1"),
        "loopback WT only"
    );
    let start = epoch_ms();
    let origin = moq_tokio::origin::spawn();
    let mut routes = Vec::new();
    let mut producers = Vec::new();
    for (index, path) in config.publish.iter().enumerate() {
        let route = origin.route(path.as_str(), Default::default())?;
        let mut broadcast = route.broadcast().clone();
        let catalog = catalog::Producer::new(&mut broadcast, catalog::Config::default())?;
        let mut options = encode::Options::default();
        options.track = Some("audio/voice".into());
        options.config = encode::Config::new(48_000, Layout::Mono);
        options.config.bitrate = Some(moq_net::bandwidth::Rate::from_bps(32_000));
        options.config.kind = None;
        let producer = encode::Producer::new(
            &broadcast,
            catalog,
            encode::Input::new(48_000, Layout::Mono),
            &options,
        )?;
        routes.push(route);
        producers.push((producer, Source::new(index)));
    }
    let mut tls = moq_tokio::connect::Config::default();
    tls.tls.root = vec!["certs/localhost.pem".into()];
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
    let transport = connection.transport().context("no negotiated transport")?;
    let protocol = connection.version().context("no negotiated protocol")?;
    println!(
        "{}",
        json!({"kind":"joined","ms":epoch_ms()-start,
        "transport":format!("{transport:?}"),"protocol":protocol.to_string()})
    );
    let mut observers = tokio::task::JoinSet::new();
    for path in config.subscribe {
        let connection = connection.clone();
        observers.spawn(async move {
            let result: Result<()> = async {
                let broadcast = connection.consume_broadcast(path.as_str())?;
                let mut catalog = catalog::Consumer::<()>::new(&broadcast, catalog::CatalogFormat::Hang).await?;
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
                let mut decoder = decode::Consumer::new(&broadcast, &rendition, "audio/voice", options).await?;
                let mut frames = 0;
                let mut last = epoch_ms();
                while let Some(read) = decoder.read().await? {
                    if let decode::Read::Frame(_) = read {
                        frames += 1;
                        let now = epoch_ms();
                        if frames == 1 || now - last >= 1000.0 {
                            println!("{}", json!({"kind":"received","path":path,"time":now,"frames":frames,"bytes":decoder.stats().bytes}));
                            last = now;
                        }
                    }
                }
                Ok(())
            }.await;
            println!("{}",json!({"kind":"subscription-ended","path":path,"result":format!("{result:?}")}));
        });
    }
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut frame = 0;
    loop {
        tokio::select! {
            _ = tick.tick(), if !producers.is_empty() => {
                for (producer, source) in &mut producers {
                    let pcm = source.chunk(0);
                    let data = Format::F32.from_interleaved_f32(&pcm, 1)?;
                    let timestamp = moq_net::Timestamp::from_micros(100_000 + frame * 20_000)?;
                    producer.write(&Frame::new(timestamp, data.into()))?;
                }
                frame += 1;
            }
            result = connection.closed() => {
                println!("{}",json!({"kind":"closed","result":format!("{result:?}")}));
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                let _ = tokio::time::timeout(Duration::from_secs(1),connection.close()).await;
                break;
            }
        }
    }
    Ok(())
}
