//! Optional client-delegation images. The camera track itself stays on WebRTC.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

use super::{Error, Result, ServerEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoMimeType {
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/png")]
    Png,
}

/// A single sampled image, still JPEG or PNG encoded. Treat it as untrusted
/// input and enforce image dimensions separately before rendering.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub delegation_id: String,
    pub frame_index: u32,
    pub offset_ms: u64,
    pub mime_type: VideoMimeType,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("mime_type", &self.mime_type)
            .field("byte_count", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Assemble one frame from `session.delegation.video.delta` events in any order.
///
/// A chunk can split a base64 quartet. Only decode after joining all fragments.
/// Bound the number of pending frames in the application and deduplicate replays
/// by event ID before calling this function.
///
/// # Errors
/// Rejects unrelated events, mixed metadata, duplicate or missing chunks,
/// invalid base64 and decoded images larger than `max_bytes`.
pub fn decode_video_frame<'a>(
    events: impl IntoIterator<Item = &'a ServerEvent>,
    max_bytes: usize,
) -> Result<VideoFrame> {
    let mut metadata = None;
    let mut chunks = BTreeMap::new();
    let mut encoded_len = 0_usize;
    let limit = base64::encoded_len(max_bytes, true).unwrap_or(usize::MAX);
    for event in events {
        let ServerEvent::DelegationVideoDelta {
            delegation_id,
            frame_index,
            offset_ms,
            mime_type,
            chunk_index,
            chunk_count,
            delta,
            ..
        } = event
        else {
            return Err(Error::Invalid("expected a delegation video delta".into()));
        };
        let current = (
            delegation_id,
            *frame_index,
            *offset_ms,
            *mime_type,
            *chunk_count,
        );
        if *metadata.get_or_insert(current) != current {
            return Err(Error::Invalid("inconsistent video frame metadata".into()));
        }
        // Never allocate based on an untrusted chunk_count or chunk_index.
        if delegation_id.is_empty()
            || delta.is_empty()
            || chunk_index >= chunk_count
            || chunks.insert(*chunk_index, delta.as_str()).is_some()
        {
            return Err(Error::Invalid("invalid or duplicate video chunk".into()));
        }
        if delta.len() > limit - encoded_len {
            return Err(Error::Invalid("video frame exceeds byte limit".into()));
        }
        encoded_len += delta.len();
    }
    let Some((id, frame_index, offset_ms, mime_type, count)) = metadata else {
        return Err(Error::Invalid("empty video frame".into()));
    };
    if chunks.len() != count as usize {
        return Err(Error::Invalid("incomplete video frame".into()));
    }
    let mut encoded = String::with_capacity(encoded_len);
    for chunk in chunks.into_values() {
        encoded.push_str(chunk);
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| Error::Invalid("video frame must be standard base64".into()))?;
    if bytes.len() > max_bytes {
        return Err(Error::Invalid("video frame exceeds byte limit".into()));
    }
    Ok(VideoFrame {
        delegation_id: id.clone(),
        frame_index,
        offset_ms,
        mime_type,
        bytes,
    })
}
