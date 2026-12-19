use oai_rt_rs::live::*;
use serde_json::{Value, json};

#[test]
fn frontend_permission_names_and_list_sizes_follow_complete_schema() {
    for name in ["error", "info", "session.input_audio.mute", "custom.9_-"] {
        let config = ClientConfig {
            data_channel: DataChannelConfig {
                allowed_client_events: Some(EventPermissions::Selected(vec![name.into()])),
                ..DataChannelConfig::default()
            },
        };
        config.validate().unwrap();
    }

    for name in [
        "",
        "all",
        "Session.start",
        ".x",
        "x.",
        "x..y",
        "foo.ä",
        "foo.\n",
    ] {
        let config = ClientConfig {
            data_channel: DataChannelConfig {
                allowed_client_events: Some(EventPermissions::Selected(vec![name.into()])),
                ..DataChannelConfig::default()
            },
        };
        assert!(config.validate().is_err(), "{name:?}");
    }
    for size in [256, 257] {
        let config = ClientConfig {
            data_channel: DataChannelConfig {
                allowed_client_events: Some(EventPermissions::Selected(vec![
                    "session.close".into();
                    size
                ])),
                allowed_server_events: Some(EventPermissions::Selected(vec![
                    ServerEventSelector {
                        event_type: "session.closed".into(),
                        response_event: None
                    };
                    size
                ])),
            },
        };
        assert_eq!(config.validate().is_ok(), size == 256);
    }
}

#[test]
fn named_tool_choices_follow_identifier_patterns_and_payload_debug_is_redacted() {
    for name in ["tool_1", "A-B", "0"] {
        ResponsesOptions {
            tool_choice: Some(ToolChoice::Named(NamedToolChoice::Function {
                name: name.into(),
            })),
            ..ResponsesOptions::default()
        }
        .validate()
        .unwrap();
    }
    for name in ["tool.name", "name space", "å"] {
        assert!(
            ResponsesOptions {
                tool_choice: Some(ToolChoice::Named(NamedToolChoice::Function {
                    name: name.into()
                })),
                ..ResponsesOptions::default()
            }
            .validate()
            .is_err()
        );
    }
    let config = SessionConfig {
        instructions: Field::Value("synthetic-private-payload".into()),
        ..SessionConfig::default()
    };
    assert!(!format!("{config:?}").contains("synthetic-private-payload"));
    assert!(!format!("{:?}", config.instructions).contains("synthetic-private-payload"));
}

#[test]
fn startup_representation_is_separate_from_realtime_and_private_live() {
    assert_eq!(
        serde_json::to_value(SessionConfig::default()).unwrap(),
        json!({"model":"gpt-live-1.2"})
    );
    assert_eq!(SessionConfig::default().model, GPT_LIVE_1_2);
    for (model, expected) in [(GPT_LIVE_1, "gpt-live-1"), (GPT_LIVE_1_1, "gpt-live-1.1")] {
        let pinned = SessionConfig {
            model: model.into(),
            ..SessionConfig::default()
        };
        assert_eq!(
            serde_json::to_value(pinned).unwrap(),
            json!({"model":expected})
        );
    }
    let full = json!({
        "model":"gpt-live-1",
        "audio":{"format":{"type":"audio/pcm","rate":16000},"output":{"voice":{"id":"authorized"}}},
        "client":{"data_channel":{"allowed_client_events":[],"allowed_server_events":[{"type":"response.event","response_event":"response.completed"}]}},
        "delegation":{"type":"responses","responses":{
            "model":"gpt-5.5","instructions":null,"max_output_tokens":64,
            "parallel_tool_calls":true,"reasoning":{"effort":"low","summary":"auto"},
            "service_tier":"priority","text":{"verbosity":"low"},
            "tools":[{"type":"function","name":"sum","parameters":{},"strict":true},{"type":"web_search"}],
            "tool_choice":{"type":"function","name":"sum"}
        }},
        "input":[{"role":"user","content":[{"type":"input_text","text":"Hello"}]}],
        "instructions":"Be brief.","store":false
    });
    let config: SessionConfig = serde_json::from_value(full.clone()).unwrap();
    assert_eq!(serde_json::to_value(config).unwrap(), full);
}

#[test]
fn sparse_update_keeps_absent_null_and_value_distinct() {
    for value in [
        json!({}),
        json!({"delegation":null}),
        json!({"delegation":{"type":"client"}}),
        json!({"delegation":{"type":"responses"}}),
        json!({"delegation":{"type":"responses","responses":{}}}),
        json!({"delegation":{"type":"responses","responses":{"instructions":null,"tools":[]}}}),
    ] {
        let update: SessionUpdate = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(update).unwrap(), value);
    }
    let omitted: SessionUpdate = serde_json::from_value(json!({})).unwrap();
    let null: SessionUpdate = serde_json::from_value(json!({"delegation":null})).unwrap();
    assert_ne!(omitted, null);
}

#[test]
fn standby_fields_preserve_omission_and_validate_bounds() {
    let request = |session: &Value| {
        decode_request::<CreateRequest>(
            &json!({"session":session, "transport":{"type":"webrtc","sdp":"offer"}}).to_string(),
        )
    };
    for policy in [
        json!({"type":"speech"}),
        json!({"type":"speech","vad_threshold":0.0}),
        json!({"type":"speech","vad_threshold":1.0}),
    ] {
        let session = json!({"model":GPT_LIVE_1_1,"wake_policy":policy});
        let typed = request(&session).unwrap();
        typed.validate().unwrap();
        assert_eq!(serde_json::to_value(&typed.session).unwrap(), session);
        for timeout in [4, 5, 60, 61] {
            let mut config = typed.session.clone();
            config.idle_timeout_s = Some(timeout);
            assert_eq!(config.validate().is_ok(), (5..=60).contains(&timeout));
        }
    }
    for standby in [
        json!({"wake_policy":null}),
        json!({"wake_policy":{}}),
        json!({"wake_policy":{"type":"sound"}}),
        json!({"wake_policy":{"type":"speech","vad_threshold":null}}),
        json!({"wake_policy":{"type":"speech","vad_threshold":1.01}}),
        json!({"wake_policy":{"type":"speech","vad_threshold":-0.01}}),
        json!({"idle_timeout_s":null}),
        json!({"idle_timeout_s":5.5}),
    ] {
        let mut session = standby;
        session["model"] = json!(GPT_LIVE_1_1);
        assert!(request(&session).is_err(), "{session}");
    }
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(VadThreshold::try_from(invalid).is_err());
    }
    for command in ["session.start", "session.update"] {
        let mut session = json!({"wake_policy":{"type":"speech"}});
        if command == "session.start" {
            session["model"] = json!(GPT_LIVE_1_1);
        }
        let event = json!({"type":command, "session":session});
        assert!(Codec::default().decode_client(&event.to_string()).is_err());
    }
}

#[test]
fn optional_nonnullable_fields_reject_null() {
    for field in ["audio", "client", "input", "store", "speech_eagerness"] {
        let mut v = json!({"model":"gpt-live-1"});
        v[field] = Value::Null;
        assert!(
            serde_json::from_value::<SessionConfig>(v).is_err(),
            "{field}"
        );
    }
    for field in ["tools", "tool_choice"] {
        let mut v = json!({});
        v[field] = Value::Null;
        assert!(
            serde_json::from_value::<ResponsesOptions>(v).is_err(),
            "{field}"
        );
    }
}

#[test]
fn all_voices_audio_formats_and_backend_options_are_representable() {
    assert_eq!(VOICES.len(), 48);
    for name in [
        "aabha", "bailin", "lino", "nader", "orkun", "sandeul", "senda", "tanyang", "yaz", "yomna",
    ] {
        assert!(VOICES.contains(&name));
    }
    for voice in VOICES {
        let v: Voice = serde_json::from_value(json!(voice)).unwrap();
        assert_eq!(serde_json::to_value(v).unwrap(), json!(voice));
    }
    for format in [
        json!({"type":"audio/pcm","rate":24000}),
        json!({"type":"audio/pcm","rate":16000}),
        json!({"type":"audio/pcmu","rate":8000}),
        json!({"type":"audio/pcma","rate":8000}),
    ] {
        let v: AudioFormat = serde_json::from_value(format.clone()).unwrap();
        assert_eq!(serde_json::to_value(v).unwrap(), format);
    }
    for tier in [
        "auto",
        "default",
        "fast_tier_temp_pilot",
        "flex",
        "priority",
        "ultrafast",
    ] {
        serde_json::from_value::<ServiceTier>(json!(tier)).unwrap();
    }
    for effort in ["none", "minimal", "low", "medium", "high", "xhigh"] {
        serde_json::from_value::<ReasoningEffort>(json!(effort)).unwrap();
    }
    assert!(serde_json::from_value::<InitialRole>(json!("system")).is_err());
    assert!(
        serde_json::from_value::<Tool>(json!({"type":"mcp","server_url":"https://example.com"}))
            .is_err()
    );
}

#[test]
fn reply_timing_round_trips_at_startup_only_across_transports() {
    let codec = Codec::default();
    for (wire, expected) in [
        ("low", SpeechEagerness::Low),
        ("medium", SpeechEagerness::Medium),
        ("high", SpeechEagerness::High),
    ] {
        let session = json!({"model":GPT_LIVE_1_2,"speech_eagerness":wire});
        let config: SessionConfig = decode_request(&session.to_string()).unwrap();
        assert_eq!(config.speech_eagerness, Some(expected));
        let event = json!({"type":"session.start","session":session});
        let start = codec.decode_client(&event.to_string()).unwrap();
        assert_eq!(serde_json::to_value(start).unwrap(), event);
        let sip = AcceptRequest {
            session: SipAcceptSession::new(config.clone()),
        };
        sip.validate().unwrap();
        assert_eq!(
            serde_json::to_value(&sip).unwrap()["session"]["speech_eagerness"],
            wire
        );
        let webrtc = CreateRequest {
            session: config,
            transport: WebRtcTransport::WebRtc {
                sdp: "offer".into(),
            },
        };
        webrtc.validate().unwrap();
        assert_eq!(serde_json::to_value(webrtc).unwrap()["session"], session);
        for kind in ["session.started", "session.updated", "session.closed"] {
            let frame = codec.decode_server(&json!({
                "type":kind,"event_id":"e","reason":"close_requested","usage":{"seconds":1},
                "session":{"id":"s","model":GPT_LIVE_1_2,"expires_at":1,"status":"active","speech_eagerness":wire}
            }).to_string()).unwrap();
            let (ServerEvent::Started { session, .. }
            | ServerEvent::Updated { session, .. }
            | ServerEvent::Closed { session, .. }) = frame.event
            else {
                panic!("expected snapshot")
            };
            assert_eq!(session.speech_eagerness, Some(expected));
        }
    }
    for value in [json!("auto"), json!(1), Value::Null] {
        let session = json!({"model":GPT_LIVE_1_2,"speech_eagerness":value});
        assert!(decode_request::<SessionConfig>(&session.to_string()).is_err());
    }
    assert!(
        codec
            .decode_client(r#"{"type":"session.update","session":{"speech_eagerness":"low"}}"#)
            .is_err()
    );
    assert!(
        codec
            .decode_fork_start(r#"{"type":"session.start","session":{"speech_eagerness":"low"}}"#)
            .is_err()
    );
}

#[test]
fn caller_audio_opt_in_is_only_for_responses_at_creation() {
    let codec = Codec::default();
    for enabled in [true, false] {
        let responses = json!({"model":"gpt-6.3-astra","include_input_audio":enabled});
        let config: ResponsesConfig = decode_request(&responses.to_string()).unwrap();
        assert_eq!(config.include_input_audio, Some(enabled));
        assert_eq!(serde_json::to_value(&config).unwrap(), responses);
        let delegation = json!({"type":"responses","responses":responses});
        let start = json!({"type":"session.start","session":{"model":GPT_LIVE_1_2,"delegation":delegation}});
        let event = codec.decode_client(&start.to_string()).unwrap();
        assert_eq!(serde_json::to_value(event).unwrap(), start);
        let update = json!({"type":"session.update","session":{"delegation":delegation}});
        assert!(codec.decode_client(&update.to_string()).is_err());
        assert!(
            codec
                .decode_fork_start(
                    &json!({"type":"session.start","session":{"delegation":delegation}})
                        .to_string()
                )
                .is_err()
        );
    }
    for bad in [Value::Null, json!("true"), json!(1)] {
        assert!(
            decode_request::<ResponsesConfig>(
                &json!({"model":"backend","include_input_audio":bad}).to_string()
            )
            .is_err()
        );
    }
    let input = r#"{"type":"session.start","session":{"model":"gpt-live-1.2","delegation":{"type":"client","include_input_audio":true}}}"#;
    assert!(codec.decode_client(input).is_err());
}

#[test]
fn safety_identifier_is_nullable_bounded_and_redacted() {
    let codec = Codec::default();
    for value in [
        Value::Null,
        json!("safe".repeat(32)),
        json!("ä".repeat(128)),
    ] {
        let session = json!({"model":GPT_LIVE_1_2,"safety_identifier":value});
        let wire = json!({"type":"session.start","session":session});
        let event = codec.decode_client(&wire.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&event).unwrap(), wire);
        assert!(!format!("{event:?}").contains("safe"));
        let frame = codec.decode_server(&json!({
            "type":"session.started","event_id":"e",
            "session":{"id":"s","model":GPT_LIVE_1_2,"expires_at":1,"status":"active","safety_identifier":value}
        }).to_string()).unwrap();
        let ServerEvent::Started { session, .. } = frame.event else {
            panic!("expected startup")
        };
        assert_eq!(
            serde_json::to_value(&session).unwrap()["safety_identifier"],
            value
        );
        assert!(!format!("{session:?}").contains("safe"));
    }
    for value in [json!("a".repeat(129)), json!(123)] {
        let wire = json!({"type":"session.start","session":{"model":GPT_LIVE_1_2,"safety_identifier":value}});
        assert!(codec.decode_client(&wire.to_string()).is_err());
    }
}
