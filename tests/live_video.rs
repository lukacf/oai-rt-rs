use oai_rt_rs::live::*;
use serde_json::{Value, json};

fn chunk(index: u32, delta: &str) -> Value {
    json!({
        "type":"session.delegation.video.delta", "event_id":format!("chunk_{index}"),
        "client_event_id":"request", "delegation_id":"private_id", "frame_index":1,
        "offset_ms":3400,"mime_type":"image/jpeg","chunk_index":index,"chunk_count":2,
        "delta":delta, "extension":{"kept":true}
    })
}

fn decode(wire: &Value) -> ServerEvent {
    let frame = Codec::default().decode_server(&wire.to_string()).unwrap();
    assert_eq!(frame.raw, *wire);
    assert_eq!(frame.client_event_id.as_deref(), Some("request"));
    assert!(!format!("{frame:?}").contains("private_id"));
    frame.event
}

#[test]
fn frame_counts_are_optional_and_chunks_can_split_a_base64_quartet() {
    let mut created = json!({"type":"session.delegation.created","event_id":"e","offset_ms":3500,
        "delegation":{"id":"d","type":"delegation","target":"client","video_frame_count":2}});
    let codec = Codec::default();
    let frame = codec.decode_server(&created.to_string()).unwrap();
    assert!(matches!(
        frame.event,
        ServerEvent::DelegationCreated {
            delegation: Delegation {
                video_frame_count: Some(2),
                ..
            },
            ..
        }
    ));
    created["delegation"]["video_frame_count"] = Value::Null;
    assert!(codec.decode_server(&created.to_string()).is_err());
    created["delegation"]
        .as_object_mut()
        .unwrap()
        .remove("video_frame_count");
    let frame = codec.decode_server(&created.to_string()).unwrap();
    assert!(matches!(
        frame.event,
        ServerEvent::DelegationCreated {
            delegation: Delegation {
                video_frame_count: None,
                ..
            },
            ..
        }
    ));

    let first = decode(&chunk(0, "/9j"));
    let last = decode(&chunk(1, "/2Q=="));
    let image = decode_video_frame([&last, &first], 4).unwrap();
    assert_eq!(image.bytes, [0xff, 0xd8, 0xff, 0xd9]);
    assert_eq!(image.mime_type, VideoMimeType::Jpeg);
    assert_eq!(image.offset_ms, 3400);
    assert_eq!(image.frame_index, 1);
    assert_eq!(image.delegation_id, "private_id");
    assert!(!format!("{image:?}").contains("private_id"));
    assert!(!format!("{image:?}").contains("255"));
    assert!(decode_video_frame([&first, &last], 3).is_err());
    assert!(decode_video_frame([&first, &last], 0).is_err());

    let mut png = chunk(0, "iVBORw0KGgo=");
    png["mime_type"] = json!("image/png");
    png["chunk_count"] = json!(1);
    let png = decode(&png);
    assert_eq!(
        decode_video_frame([&png], 8).unwrap().mime_type,
        VideoMimeType::Png
    );
    // The limit must also hold when the encoded length is the same after padding.
    assert!(decode_video_frame([&png], 7).is_err());
}

#[test]
fn no_partial_or_mixed_images_and_no_reservation_from_wire_counts() {
    let first = decode(&chunk(0, "/9j"));
    assert!(decode_video_frame([], 100).is_err());
    assert!(decode_video_frame([&ServerEvent::Unknown], 100).is_err());
    assert!(decode_video_frame([&first], 100).is_err());
    assert!(decode_video_frame([&first, &first], 100).is_err());
    for (field, value) in [
        ("mime_type", json!("image/png")),
        ("frame_index", json!(0)),
        ("offset_ms", json!(3401)),
        ("delegation_id", json!("other")),
        ("chunk_count", json!(3)),
        ("delta", json!("!bad!")),
    ] {
        let mut last = chunk(1, "/2Q==");
        last[field] = value;
        let error = decode_video_frame([&first, &decode(&last)], 100).unwrap_err();
        assert!(!format!("{error}").contains("private_id"));
    }
    let mut huge = chunk(0, "AQ==");
    huge["chunk_count"] = json!(u32::MAX);
    assert!(decode_video_frame([&decode(&huge)], 3).is_err());
}

#[test]
fn malformed_video_is_never_an_unknown_event_or_an_input_command() {
    let codec = Codec::default();
    for (field, value) in [
        ("chunk_count", json!(0)),
        ("chunk_count", json!(1)),
        ("chunk_index", json!(-1)),
        ("frame_index", json!(0.5)),
        ("offset_ms", json!(-10)),
        ("mime_type", json!("video/h264")),
        ("delta", Value::Null),
        ("delta", json!("")),
        ("delegation_id", json!("")),
    ] {
        let mut wire = chunk(1, "/2Q==");
        wire[field] = value;
        assert!(
            matches!(codec.decode_server(&wire.to_string()),Err(Error::MalformedEvent{raw,..}) if raw == wire)
        );
    }
    assert!(codec.decode_client(&chunk(0, "/9j").to_string()).is_err());
    assert!(
        codec
            .decode_client(r#"{"type":"session.input_video.append","video":"AQ=="}"#)
            .is_err()
    );
    assert!(
        codec
            .decode_client(
                r#"{"type":"session.start","session":{"model":"gpt-live-1.2","video":true}}"#
            )
            .is_err()
    );
}
