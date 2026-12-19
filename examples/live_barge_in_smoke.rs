//! Bounded, billable full-duplex interruption test. See `docs/live.md` for the
//! synthetic "Stop ... say only pineapple" PCM16LE/24 kHz input.
mod support;
use oai_rt_rs::live::{
    AudioConfig, AudioFormat, AudioOutput, ClientEvent, CloseReason, Command, Error, Field,
    GPT_LIVE_1_2, LiveClient, LiveConnection, Nullable, Result, ServerEvent, SessionConfig,
    SpeechEagerness, Voice, validate_audio_bytes,
};
use std::time::Duration;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep};

const FORMAT: AudioFormat = AudioFormat::Pcm { rate: 24_000 };
const CHUNK: usize = 480 * 2;

#[derive(Default)]
struct Evidence {
    counting: String,
    caller: String,
    reply: String,
    before: support::Speech,
    after: support::Speech,
    overlap: bool,
    triggered: bool,
}

fn words(text: &str) -> impl DoubleEndedIterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

impl Evidence {
    fn ready(&self) -> bool {
        self.before.qualified()
            && self.before.voiced_now()
            && words(&self.counting).any(|word| matches!(word, "two" | "2"))
    }

    fn heard(&self, word: &str) -> bool {
        words(&self.caller).any(|w| w == word)
    }

    fn complete(&self) -> bool {
        self.triggered
            && self.overlap
            && self.heard("stop")
            && self.heard("pineapple")
            && words(&self.reply).next_back() == Some("pineapple")
            && !words(&self.reply).any(|word| matches!(word, "hundred" | "100"))
            && self.after.qualified()
    }
}

async fn interrupt(connection: &mut LiveConnection, pcm: &[u8]) -> Result<Evidence> {
    let sender = connection.sender();
    sender
        .send(ClientEvent {
            event_id: Field::Value("count".into()),
            command: Command::CommentaryAppend {
                content: "Start counting aloud continuously from one to one hundred now.".into(),
                delegation_id: Nullable(None),
            },
        })
        .await?;
    let mut evidence = Evidence::default();
    let mut acks = support::Acks::new(&[("session.commentary.appended", "count")]);
    let mut chunks = pcm.chunks(CHUNK);
    let mut microphone = support::Speech::default();
    let mut output = support::Speech::default();
    let mut last_voiced_input: Option<Instant> = None;
    let mut answered = None;
    let mut tick = interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let deadline = sleep(Duration::from_secs(16));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => {
                eprintln!("{}", serde_json::json!({
                    "ack": acks.complete(),
                    "interrupted": evidence.triggered,
                    "heard_stop": evidence.heard("stop"),
                    "heard_target": evidence.heard("pineapple"),
                    "answered": words(&evidence.reply).next_back() == Some("pineapple"),
                    "before": evidence.before.report(),
                    "after": evidence.after.report(),
                    "concurrent_voiced_audio": evidence.overlap
                }));
                return Err(Error::Timeout);
            }
            _ = tick.tick() => {
                let samples = if evidence.triggered { chunks.next() } else { None };
                let samples = samples.unwrap_or(&[0; CHUNK]);
                sender.send_audio(samples).await?;
                microphone.add(samples, FORMAT)?;
                if microphone.voiced_now() {
                    last_voiced_input = Some(Instant::now());
                }
                if acks.complete() && evidence.complete() {
                    let first = answered.get_or_insert_with(Instant::now);
                    if first.elapsed() >= Duration::from_millis(750) {
                        return Ok(evidence);
                    }
                } else {
                    answered = None;
                }
            }
            event = connection.next_event() => {
                let frame = event?.ok_or(Error::UnconfirmedClose)?;
                support::check_frame(&frame)?;
                acks.observe(&frame);
                if let Some(chunk) = frame.audio(sender.role(), FORMAT)? {
                    output.add(&chunk.bytes, FORMAT)?;
                    // Require fresh voiced output after we start sending speech.
                    // Caption intervals are estimates, not playback timestamps.
                    if !evidence.heard("stop") && output.voiced_now()
                        && last_voiced_input.is_some_and(|t| t.elapsed() <= Duration::from_millis(40)) {
                        evidence.overlap = true;
                    }
                    if !evidence.triggered {
                        evidence.before.add(&chunk.bytes, FORMAT)?;
                        evidence.triggered = evidence.ready();
                    } else if evidence.heard("pineapple") {
                        evidence.after.add(&chunk.bytes, FORMAT)?;
                    }
                }
                match frame.event {
                    ServerEvent::InputTranscriptDelta { delta, .. } if evidence.triggered => {
                        support::append_text(&mut evidence.caller, &delta.to_lowercase())?;
                    }
                    ServerEvent::OutputTranscriptDelta { delta, .. } => {
                        // Input and output transcripts can arrive in either order.
                        if evidence.triggered {
                            support::append_text(&mut evidence.reply, &delta.to_lowercase())?;
                        } else {
                            support::append_text(&mut evidence.counting, &delta.to_lowercase())?;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let path = std::env::args()
        .nth(1)
        .ok_or_else(|| Error::Invalid("supply the synthetic interruption PCM file".into()))?;
    let pcm = std::fs::read(path)
        .map_err(|_| Error::Invalid("could not read synthetic sample".into()))?;
    validate_audio_bytes(&pcm, FORMAT)?;
    if pcm.len() > CHUNK * 50 * 10 {
        return Err(Error::Invalid(
            "use at most ten seconds of synthetic speech".into(),
        ));
    }
    let key = std::env::var("OPENAI_API_KEY")
        .map_err(|_| Error::Invalid("OPENAI_API_KEY is required".into()))?;
    let client = LiveClient::new(&key)?;
    let mut connection = client.connect(SessionConfig {
        instructions: Field::Value(
            "When cued, count steadily from one to one hundred with no pauses between the numbers. \
             Interruption policy: stop immediately when the caller interrupts. Listen until they \
             finish, follow their new request exactly and do not resume counting.".into(),
        ),
        speech_eagerness: Some(SpeechEagerness::Low),
        audio: Some(AudioConfig {
            output: Some(AudioOutput { voice: Some(Voice::Named("aabha".into())) }),
            ..AudioConfig::default()
        }),
        ..SessionConfig::default()
    }).await?;
    let result = interrupt(&mut connection, &pcm).await;
    let closed = support::close(&mut connection).await?;
    let evidence = result?;
    let ServerEvent::Closed {
        session,
        usage,
        reason: CloseReason::CloseRequested,
        ..
    } = closed.event
    else {
        return Err(Error::UnconfirmedClose);
    };
    if session.model != GPT_LIVE_1_2 || session.speech_eagerness != Some(SpeechEagerness::Low) {
        return Err(Error::Invalid("unexpected model or reply timing".into()));
    }
    println!(
        "{}",
        serde_json::json!({
            "probe": "public-live-barge-in",
            "model": session.model,
            "interruption_recognized": true,
            "new_request_answered": true,
            "concurrent_voiced_audio": evidence.overlap,
            "before": evidence.before.report(),
            "after": evidence.after.report(),
            "final_seconds": usage.seconds
        })
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_interrupt_during_spoken_counting() {
        let mut evidence = Evidence {
            counting: "one, two".into(),
            ..Evidence::default()
        };
        assert!(!evidence.ready());
        evidence.before.add(&[4; CHUNK * 10], FORMAT).unwrap();
        assert!(evidence.ready());
        evidence.counting = "12".into();
        assert!(!evidence.ready());
        evidence.counting = "1, 2".into();
        assert!(evidence.ready());
        evidence.before.add(&[0; CHUNK], FORMAT).unwrap();
        assert!(!evidence.ready());
    }

    #[test]
    fn interruption_requires_overlap_recognition_and_a_spoken_change_of_course() {
        let mut evidence = Evidence {
            triggered: true,
            caller: "stop. say only pineapple.".into(),
            reply: "three. pineapple!".into(),
            ..Evidence::default()
        };
        assert!(!evidence.complete());
        evidence.after.add(&[4; CHUNK * 10], FORMAT).unwrap();
        assert!(!evidence.complete());
        evidence.overlap = true;
        assert!(evidence.complete());
        evidence.caller = "nonstop pineapples".into();
        assert!(!evidence.complete());
        evidence.caller = "stop. say only pineapple.".into();
        for reply in [
            "100. pineapple",
            "one hundred, pineapple",
            "pineapple. four",
        ] {
            evidence.reply = reply.into();
            assert!(!evidence.complete());
        }
    }
}
