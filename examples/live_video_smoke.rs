//! Run via `scripts/live_video_smoke.py`. The only output is a private pipe
//! to the synthetic peer. Never log the SDP answers or the connection ID.
use oai_rt_rs::live::{
    ConnectionRefresh, ConnectionRequest, Error, Field, LiveClient, Result, SessionConfig,
    SpeechEagerness, WebRtcTransport,
};
use serde::Deserialize;
use serde_json::json;
use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offers {
    original: String,
    refresh: String,
    server_start: bool,
    dcid: Option<u16>,
}

fn check_expiry(expires_at: u64) -> Result<()> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid("invalid system time".into()))?;
    if expires_at <= now.as_secs() {
        return Err(Error::Invalid("provider returned an expired ticket".into()));
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let key = std::env::var("OPENAI_API_KEY")
        .map_err(|_| Error::Invalid("OPENAI_API_KEY is required".into()))?;
    let offers: Offers = serde_json::from_reader(std::io::stdin().lock().take(262_144))?;
    let client = LiveClient::new(&key)?;
    let transport = |sdp| match offers.dcid {
        Some(dcid) => WebRtcTransport::Negotiated { sdp, dcid },
        None => WebRtcTransport::WebRtc { sdp },
    };
    let mut request = ConnectionRequest {
        transport: transport(offers.original),
        app: Some(serde_json::Map::from_iter([(
            "ref".into(),
            json!("synthetic-video"),
        )])),
        session: (!offers.server_start).then(|| SessionConfig {
            speech_eagerness: Some(SpeechEagerness::Medium),
            instructions: Field::Value(
                "Wait silently until asked to identify the color of the current view. \
                 When asked, say only its English color name. Stop speaking if interrupted."
                    .into(),
            ),
            ..SessionConfig::default()
        }),
    };
    let ticket = client.create_connection(&request).await?;
    check_expiry(ticket.expires_at)?;
    request.transport = transport(offers.refresh);
    let refresh = client.refresh_connection(&ticket.id, &request).await?;
    let replacement = match refresh {
        ConnectionRefresh::Refreshed { expires_at } => {
            check_expiry(expires_at)?;
            None
        }
        ConnectionRefresh::Replaced(new) => {
            check_expiry(new.expires_at)?;
            Some(new)
        }
    };
    println!(
        "{}",
        json!({
            "original":ticket.transport.sdp(),
            "replacement":replacement.as_ref().map(|new|new.transport.sdp()),
        })
    );
    Ok(())
}
