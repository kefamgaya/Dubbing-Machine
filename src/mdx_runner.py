import hashlib
import sys
from pathlib import Path

import numpy as np
import onnxruntime as ort
from scipy import fft, signal
import soundfile as sf


RATE = 48000
HOP = 1024
FRAMES = 256
BLOCK = 24 * RATE
CONTEXT = 6 * RATE


class Separator:
    def __init__(self, model, device, n_fft, bins):
        self.n_fft = n_fft
        self.bins = bins
        self.window = signal.windows.hann(n_fft, sym=False).astype(np.float32)
        self.window_squared = self.window ** 2
        self.length = (FRAMES - 1) * HOP
        self.hop = self.length * 3 // 4
        self.blend = signal.windows.hann(self.length).astype(np.float32)
        options = ort.SessionOptions()
        options.intra_op_num_threads = 4
        providers = ["CPUExecutionProvider"]
        if device == "cuda":
            ort.preload_dlls(directory="")
            providers.insert(0, ("CUDAExecutionProvider", {
                "cudnn_conv_algo_search": "HEURISTIC",
                "cudnn_conv_use_max_workspace": "0",
                "do_copy_in_default_stream": "1",
            }))
        self.session = ort.InferenceSession(str(model), options, providers=providers)
        if device == "cuda" and "CUDAExecutionProvider" not in self.session.get_providers():
            raise RuntimeError("CUDA could not start. Check your NVIDIA driver or select CPU in Settings.")
        self.session.disable_fallback()
        self.model_input = self.session.get_inputs()[0]
        if self.model_input.shape[1:] != [4, bins, FRAMES]:
            raise ValueError(f"Unexpected MDX model input shape: {self.model_input.shape}")

    def predict(self, audio):
        trim = self.n_fft // 2
        padded = np.pad(audio, ((0, 0), (trim, trim)), mode="reflect")
        frames = np.lib.stride_tricks.sliding_window_view(padded, self.n_fft, axis=1)[:, ::HOP]
        spectrum = fft.rfft(frames * self.window, axis=2)[:, :, :self.bins].transpose(0, 2, 1)
        features = np.empty((1, 4, self.bins, FRAMES), dtype=np.float32)
        features[0, 0::2] = spectrum.real
        features[0, 1::2] = spectrum.imag
        features[:, :, :3, :] = 0
        estimate = self.session.run(None, {self.model_input.name: features})[0]
        if estimate.shape != features.shape:
            raise ValueError(f"Unexpected MDX model output shape: {estimate.shape}")

        spectrum = estimate[0, 0::2] + 1j * estimate[0, 1::2]
        frames = fft.irfft(spectrum.transpose(0, 2, 1), n=self.n_fft, axis=2) * self.window
        waveform = np.zeros_like(padded)
        scale = np.zeros(padded.shape[1], dtype=np.float32)
        for index in range(FRAMES):
            target = slice(index * HOP, index * HOP + self.n_fft)
            waveform[:, target] += frames[:, index]
            scale[target] += self.window_squared
        center = slice(trim, trim + self.length)
        return waveform[:, center] / scale[center]

    def vocals(self, stereo):
        peak = np.max(np.abs(stereo))
        if peak < 1e-7:
            return np.zeros_like(stereo)
        audio = signal.resample_poly(stereo.T / peak, 147, 160, axis=1)
        trim = self.n_fft // 2
        start_points = range(0, audio.shape[1] + trim, self.hop)
        size = start_points[-1] + self.length
        padded = np.pad(audio, ((0, 0), (trim, size - trim - audio.shape[1])))
        waveform = np.zeros_like(padded)
        scale = np.zeros(size, dtype=np.float32)
        for start in start_points:
            target = slice(start, start + self.length)
            waveform[:, target] += self.predict(padded[:, target]) * self.blend
            scale[target] += self.blend
        center = slice(trim, trim + audio.shape[1])
        vocals = waveform[:, center] / scale[center] * peak
        return signal.resample_poly(vocals, 160, 147, axis=1).T[:len(stereo)]


def completed_frames(path, total):
    if path.is_file():
        try:
            info = sf.info(path)
        except sf.LibsndfileError:
            return 0
        if (info.samplerate, info.channels, info.subtype) == (RATE, 2, "FLOAT"):
            if info.frames == total:
                return total
            if info.frames < total:
                return info.frames // BLOCK * BLOCK
    return 0


def write_block(path, start, samples):
    if start == 0:
        writer = sf.SoundFile(path, "w", RATE, 2, subtype="FLOAT", format="WAV")
    else:
        writer = sf.SoundFile(path, "r+")
        writer.seek(start)
    with writer:
        writer.write(samples)


def separate(source, vocals_path, background_path, model, digest, device, n_fft, bins, gain):
    with model.open("rb") as checkpoint:
        if hashlib.file_digest(checkpoint, "sha256").hexdigest() != digest:
            raise ValueError(f"Invalid MDX checkpoint: {model}")
    with sf.SoundFile(source) as reader:
        if (reader.samplerate, reader.channels) != (RATE, 2) or reader.frames <= 0:
            raise ValueError("The separator needs a nonempty 48 kHz stereo soundtrack.")
        done = min(completed_frames(path, reader.frames) for path in (vocals_path, background_path))
        total = (reader.frames + BLOCK - 1) // BLOCK
        print(f"{(done + BLOCK - 1) // BLOCK}/{total}", flush=True)
        if done == reader.frames:
            return
        separator = Separator(model, device, n_fft, bins)
        for start in range(done, reader.frames, BLOCK):
            end = min(start + BLOCK, reader.frames)
            read_start = max(0, start - CONTEXT)
            read_end = min(end + CONTEXT, reader.frames)
            reader.seek(read_start)
            original = reader.read(read_end - read_start, dtype="float32", always_2d=True)
            keep = slice(start - read_start, end - read_start)
            vocals = separator.vocals(original)[keep] * gain
            # The residual keeps both music and sound effects in stereo.
            background = original[keep] - vocals
            for samples in (vocals, background):
                if len(samples) != end - start or not np.isfinite(samples).all():
                    raise ValueError("The separator generated invalid samples.")
            write_block(vocals_path, start, vocals)
            write_block(background_path, start, background)
            print(f"{start // BLOCK + 1}/{total}", flush=True)


if __name__ == "__main__":
    source, vocals, background, model, digest, device, n_fft, bins, gain = sys.argv[1:]
    separate(Path(source), Path(vocals), Path(background), Path(model), digest, device,
             int(n_fft), int(bins), float(gain))
