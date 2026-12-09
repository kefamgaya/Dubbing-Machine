"""Run the BandIt v2 separator on bounded stereo windows.

Writes two layers: isolated vocals and the music-and-effects background.
"""

import argparse
from contextlib import ExitStack

import numpy as np
import soundfile as sf
import torch
from bandit_infer import BanditSession
from bandit_infer._v2.inference import StandardTensorChunkedInferenceHandler


RATE = 48000
BLOCK = 24 * RATE
CONTEXT = 4 * RATE
STEMS = ("speech", "music", "effects")
LAYERS = ("vocals", "background")


def completed_frames(paths, total):
    try:
        streams = [sf.info(path) for path in paths]
    except (OSError, RuntimeError):
        return 0
    if any(
        stream.samplerate != RATE
        or stream.channels != 2
        or stream.subtype != "FLOAT"
        or stream.frames > total
        for stream in streams
    ):
        return 0
    completed = min(stream.frames for stream in streams)
    return total if completed == total else completed // BLOCK * BLOCK


def separate(args):
    torch.set_num_threads(min(4, torch.get_num_threads()))
    with ExitStack() as stack:
        source = stack.enter_context(sf.SoundFile(args.source))
        if (source.samplerate, source.channels) != (RATE, 2):
            raise ValueError("BandIt requires 48 kHz stereo audio")
        resume = completed_frames(args.outputs, len(source))
        print(f"{resume}/{len(source)}", flush=True)
        if resume == len(source):
            return

        def load(device):
            session = stack.enter_context(BanditSession(
                "v2-multi",
                device=device,
                checkpoint_path=args.model,
                checkpoint_sha256=args.sha256,
            ))
            # The pinned runtime uses eight-second windows. A four-second hop
            # keeps Hann overlap-add while reducing repeated inference.
            session._runtime.handler = StandardTensorChunkedInferenceHandler(
                chunk_size_seconds=8.0,
                hop_size_seconds=4.0,
                inference_batch_size=1,
                fs=RATE,
            ).to(device).eval()
            return session

        device = args.device if torch.cuda.is_available() else "cpu"
        session = load(device)
        for start in range(resume, len(source), BLOCK):
            end = min(start + BLOCK, len(source))
            first = max(0, start - CONTEXT)
            last = min(end + CONTEXT, len(source))
            source.seek(first)
            samples = source.read(last - first, dtype="float32", always_2d=True)
            if np.any(samples):
                try:
                    stems = session.infer(samples.T, sample_rate=RATE)
                except torch.cuda.OutOfMemoryError:
                    if device != "cuda":
                        raise
                    device = "cpu"
                    session.close()
                    torch.cuda.empty_cache()
                    session = load(device)
                    stems = session.infer(samples.T, sample_rate=RATE)
            else:
                stems = dict.fromkeys(STEMS, samples.T)
            # Dubbing only needs two layers: the voices to replace and
            # everything else (music and effects) to keep under the new voices.
            layers = {
                "vocals": stems["speech"],
                "background": stems["music"] + stems["effects"],
            }
            for name, path in zip(LAYERS, args.outputs):
                frames = layers[name][:, start - first : end - first].T
                if frames.shape != (end - start, 2) or not np.isfinite(frames).all():
                    raise ValueError(f"BandIt returned invalid {name} audio")
                if start == 0:
                    output = sf.SoundFile(path, "w", RATE, 2, subtype="FLOAT", format="WAV")
                else:
                    output = sf.SoundFile(path, "r+")
                with output:
                    output.seek(start)
                    output.write(frames)
            print(f"{end}/{len(source)}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source")
    parser.add_argument("model")
    parser.add_argument("sha256")
    parser.add_argument("device", choices=("cpu", "cuda"))
    parser.add_argument("outputs", nargs=2)
    separate(parser.parse_args())
