#!/usr/bin/env python3
"""Exercise Live 1.2 Instant Connect using real WebRTC offers and synthetic media.

Requires aiortc and av. --signaling-only never applies an answer. Full activation
is billable. SDP, keys, IDs, transcripts and media stay off the console.
"""
import argparse
import asyncio
import json
import random
import re

from aiortc import (RTCConfiguration, RTCPeerConnection, RTCRtpSender, RTCSessionDescription,
                    VideoStreamTrack)
from aiortc.mediastreams import MediaStreamError
from aiortc.sdp import SessionDescription
from av import VideoFrame

from live_probe_support import PeerEvents, SpeechEvidence, strict_json
from live_webrtc_smoke import Silence, mono_samples


class Color(VideoStreamTrack):
    """Solid primary color in limited-range YUV. The answer isn't in the prompt."""

    COLORS = {"red": (81, 90, 240), "green": (145, 54, 34), "blue": (41, 240, 110)}

    def __init__(self, name):
        super().__init__()
        self.yuv = self.COLORS[name]

    async def recv(self):
        pts, time_base = await self.next_timestamp()
        frame = VideoFrame(width=320, height=240, format="yuv420p")
        for value, plane in zip(self.yuv, frame.planes):
            plane.update(bytes([value]) * plane.buffer_size)
        frame.pts, frame.time_base = pts, time_base
        return frame


def check_sdp(sdp, direction):
    sections = SessionDescription.parse(sdp).media
    if not any(m.kind == "audio" and m.port and m.direction == "sendrecv" for m in sections):
        raise RuntimeError("no two-way audio in the SDP")
    if not any(m.kind == "video" and m.port and m.direction == direction and
               any(c.mimeType.lower() == "video/h264" and c.payloadType in m.fmt
                   for c in m.rtp.codecs) for m in sections):
        raise RuntimeError("H.264 video was not negotiated in the expected direction")
    if not any(m.kind == "application" and m.port for m in sections):
        raise RuntimeError("data channel was not negotiated")


class Peer:
    def __init__(self, dcid=None):
        self.pc = RTCPeerConnection(RTCConfiguration(iceServers=[]))
        self.audio = self.pc.addTransceiver("audio")
        self.video = self.pc.addTransceiver("video", direction="sendonly")
        self.video.setCodecPreferences([c for c in RTCRtpSender.getCapabilities("video").codecs
                                        if c.mimeType.lower() == "video/h264"])
        self.channel = self.pc.createDataChannel("oai-events", negotiated=dcid is not None, id=dcid)

    async def offer(self):
        await self.pc.setLocalDescription(await self.pc.createOffer())
        sdp = self.pc.localDescription.sdp
        check_sdp(sdp, "sendonly")
        return sdp


async def prepare(binary, peers, server_start):
    original, refresh = await asyncio.gather(*(p.offer() for p in peers))
    process = await asyncio.create_subprocess_exec(
        binary, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        payload = json.dumps(dict(original=original, refresh=refresh, server_start=server_start,
                                  dcid=peers[0].channel.id))
        out, _ = await asyncio.wait_for(process.communicate(payload.encode()), 65)
        if process.returncode:
            raise RuntimeError("Rust Instant Connect creation or refresh failed")
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()
    answers = strict_json(out)
    check_sdp(answers["original"], "recvonly")
    if answers["replacement"] is not None:
        check_sdp(answers["replacement"], "recvonly")
        return peers[1], answers["replacement"], "replaced"
    return peers[0], answers["original"], "refreshed"


async def activate(peer, answer):
    evidence = PeerEvents(False)
    started, closed = asyncio.Event(), asyncio.Event()
    pending = None
    closing = False
    sessions = {}
    speech = SpeechEvidence()
    audio_tasks = []

    @peer.channel.on("message")
    def message(data):
        nonlocal pending
        event = evidence.observe(data)
        if evidence.closed:
            closed.set()
        if event is None or evidence.first_error:
            return
        kind = event["type"]
        if kind in ("session.started", "session.closed"):
            snapshot = event["session"]
            if (kind in sessions or snapshot["model"] != "gpt-live-1.2"
                    or snapshot.get("speech_eagerness") != "medium"):
                evidence.fail("unexpected session snapshot")
            sessions[kind] = snapshot["id"]
            if kind == "session.started":
                started.set()
            else:
                if not closing or event["reason"] != "close_requested":
                    evidence.fail("unexpected close reason")
                sessions["seconds"] = event["usage"]["seconds"]
        if kind == "session.instructions.appended":
            if not pending or pending != event.get("client_event_id"):
                evidence.fail("unexpected camera instruction acknowledgment")
            pending = None

    async def receive(track):
        try:
            while True:
                frame = await track.recv()
                speech.add(mono_samples(frame), frame.sample_rate)
        except MediaStreamError:
            if not closing:
                evidence.fail("audio ended before close")
        except (ValueError, TypeError):
            evidence.fail("malformed audio")

    @peer.pc.on("track")
    def track_received(track):
        if track.kind == "audio":
            audio_tasks.append(asyncio.create_task(receive(track)))

    async def until(predicate, seconds, failure):
        deadline = asyncio.get_running_loop().time() + seconds
        while not predicate():
            evidence.check()
            if any(task.done() for task in audio_tasks):
                raise RuntimeError("audio receiver failed")
            if peer.pc.connectionState in ("failed", "closed") or asyncio.get_running_loop().time() >= deadline:
                raise RuntimeError(failure)
            await asyncio.sleep(.05)
        evidence.check()

    def instruct(event_id, content):
        nonlocal pending
        pending = event_id
        peer.channel.send(json.dumps(dict(type="session.instructions.append", event_id=event_id,
                                          content=content, delegation_id=None)))

    microphone = Silence()
    peer.audio.sender.replaceTrack(microphone)
    colors = random.sample(list(Color.COLORS), 2)
    try:
        await peer.pc.setRemoteDescription(RTCSessionDescription(sdp=answer, type="answer"))
        await until(started.is_set, 15, "no session.started after applying the answer")
        if peer.video.currentDirection != "sendonly":
            raise RuntimeError("video transceiver cannot send")
        for index, color in enumerate(colors):
            camera = Color(color)
            try:
                peer.video.sender.replaceTrack(camera)
                # Allow time for the server to sample the new view.
                await asyncio.sleep(2)
                offset = len(evidence.transcript)
                speech = SpeechEvidence()
                instruct(f"view-{index}", "The camera is on. Look at the new frames now. Say just the dominant color.")
                await until(lambda: not pending and speech.qualified and
                            re.findall("[a-z]+", evidence.transcript[offset:].lower()) == [color],
                            12, "did not receive the expected spoken camera color")
            finally:
                peer.video.sender.replaceTrack(None)
                camera.stop()
            instruct(f"off-{index}", "The camera is off. Treat earlier images as history. Remain silent.")
            sent = microphone.samples_sent
            await until(lambda: not pending and microphone.samples_sent >= sent + 12000, 5,
                        "audio did not continue while the camera was off")
    finally:
        closing = True
        try:
            if peer.channel.readyState == "open" and not closed.is_set():
                peer.channel.send('{"type":"session.close"}')
                await asyncio.wait_for(closed.wait(), 10)
        finally:
            microphone.stop()
            for task in audio_tasks:
                task.cancel()
            outcomes = await asyncio.gather(*audio_tasks, return_exceptions=True)
            if any(isinstance(o, BaseException) and not isinstance(o, asyncio.CancelledError)
                   for o in outcomes):
                evidence.fail("audio receiver failed")
    evidence.check()
    if not closed.is_set() or sessions["session.started"] != sessions["session.closed"]:
        raise RuntimeError("session identity or final usage unconfirmed")
    return dict(views_matched=2, final_seconds=sessions["seconds"], closed=True)


async def probe(args):
    peers = [Peer(args.dcid), Peer(args.dcid)]
    try:
        peer, answer, outcome = await prepare(args.binary, peers, args.server_start)
        result = dict(probe="public-live-instant-connect", refresh=outcome, h264=True,
                      server_start=args.server_start, pre_negotiated=args.dcid is not None, activated=False)
        if not args.signaling_only:
            result.update(await activate(peer, answer), activated=True)
        print(json.dumps(result, sort_keys=True))
    finally:
        for peer in peers:
            await peer.pc.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, help="Built Rust live_video_smoke example")
    parser.add_argument("--signaling-only", action="store_true", help="Never activate the tickets")
    parser.add_argument("--server-start", action="store_true", help="Prepare without session")
    parser.add_argument("--dcid", type=int, help="Pre-negotiate a data channel on both peers")
    options = parser.parse_args()
    if options.dcid is not None and not 0 <= options.dcid <= 65534:
        parser.error("--dcid must be 0 through 65534")
    if options.server_start and not options.signaling_only:
        parser.error("server startup requires a project webhook, use --signaling-only for this probe")
    asyncio.run(probe(options))
