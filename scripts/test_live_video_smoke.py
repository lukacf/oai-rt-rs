"""Optional, offline H.264 and two-way audio test for the public Live video probe."""
import array
import asyncio
import itertools
import json
import math
import unittest
from unittest.mock import patch

try:
    import aiortc
except ModuleNotFoundError:
    aiortc = None


@unittest.skipIf(aiortc is None, "install aiortc and av to exercise the media path")
class VideoLoopback(unittest.IsolatedAsyncioTestCase):
    def test_video_signaling_requires_active_h264_audio_and_data(self):
        from live_video_smoke import check_sdp

        sdp = "\r\n".join([
            "v=0", "o=- 1234 2 IN IP4 127.0.0.1", "s=-", "t=0 0",
            "m=audio 9 UDP/TLS/RTP/SAVPF 111", "a=sendrecv", "a=rtpmap:111 opus/48000/2",
            "m=video 9 UDP/TLS/RTP/SAVPF 96", "a=recvonly", "a=rtpmap:96 H264/90000",
            "m=application 9 UDP/DTLS/SCTP webrtc-datachannel", "a=sctp-port:5000", "",
        ])
        check_sdp(sdp, "recvonly")
        for field, invalid in [
                ("video 9", "video 0"), ("recvonly", "inactive"), ("H264", "VP8"),
                ("audio 9", "audio 0"), ("sendrecv", "recvonly"), ("application 9", "application 0")]:
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                check_sdp(sdp.replace(field, invalid), "recvonly")

    # Keep both peers on this machine, including in an environment with no
    # non-loopback interfaces. No OpenAI calls, credentials or devices.
    @patch("aioice.ice.get_host_addresses", return_value=["127.0.0.1"])
    async def test_video_replacement_and_continuous_audio(self, _addresses):
        from live_video_smoke import Color, Peer, Silence, activate, check_sdp

        class Tone(Silence):
            async def recv(self):
                frame = await super().recv()
                samples = array.array("h", (int(9000 * math.sin(i * math.pi / 48))
                                             for i in range(frame.samples)))
                frame.planes[0].update(samples.tobytes())
                return frame

        peer = Peer()
        remote = aiortc.RTCPeerConnection(aiortc.RTCConfiguration(iceServers=[]))
        session = dict(id="local", model="gpt-live-1.2", speech_eagerness="medium",
                       status="active", expires_at=1800000000)
        tasks, colors, checkpoints = [], [], []
        audio_frames = 0

        async def receive(track):
            nonlocal audio_frames
            while True:
                frame = await track.recv()
                if track.kind == "audio":
                    audio_frames += 1
                    continue
                # Read the decoded YUV from the remote peer, never the source track.
                pixel = tuple(bytes(plane)[0] for plane in frame.planes)
                for name, yuv in Color.COLORS.items():
                    if all(abs(x - y) < 10 for x, y in zip(pixel, yuv)):
                        if not colors or colors[-1] != name:
                            colors.append(name)
                        break

        @remote.on("track")
        def on_track(track):
            tasks.append(asyncio.create_task(receive(track)))

        @remote.on("datachannel")
        def on_channel(channel):
            ids = itertools.count()

            def send(kind, **fields):
                channel.send(json.dumps(dict(type=kind, event_id=str(next(ids)), **fields)))

            @channel.on("message")
            def on_message(text):
                command = json.loads(text)
                if command["type"] == "session.close":
                    send("session.closed", session=session, usage={"seconds": 5},
                         reason="close_requested")
                    return
                checkpoints.append(audio_frames)
                send("session.instructions.appended", client_event_id=command["event_id"])
                if command["event_id"].startswith("view-") and colors:
                    send("session.output_transcript.delta", delta=colors[-1], start_ms=0, end_ms=300)

            send("session.started", session=session)

        try:
            offer = await peer.offer()
            await remote.setRemoteDescription(aiortc.RTCSessionDescription(sdp=offer, type="offer"))
            remote.addTrack(Tone())
            await remote.setLocalDescription(await remote.createAnswer())
            answer = remote.localDescription.sdp
            check_sdp(answer, "recvonly")
            result = await activate(peer, answer)
            self.assertEqual(result, dict(views_matched=2, final_seconds=5, closed=True))
            self.assertEqual(len(set(colors)), 2)
            self.assertEqual(len(checkpoints), 4)
            self.assertTrue(all(b > a for a, b in zip([0] + checkpoints, checkpoints)))
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
            await asyncio.gather(peer.pc.close(), remote.close())
