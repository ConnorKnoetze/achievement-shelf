"""Builds upscaler.bin, the icon upscaler's weights (src/upscale.rs), from Real-ESRGAN's
releases. Needs numpy only, not PyTorch.

    curl -LO https://github.com/xinntao/Real-ESRGAN/releases/download/v0.2.5.0/realesr-general-x4v3.pth
    curl -LO https://github.com/xinntao/Real-ESRGAN/releases/download/v0.2.5.0/realesr-general-wdn-x4v3.pth
    python convert.py realesr-general-x4v3.pth realesr-general-wdn-x4v3.pth upscaler.bin

The two models are blended half and half, as Real-ESRGAN's own `--denoise_strength 0.5` does:
the plain one keeps detail, the denoising one cleans up JPEG artefacts. The output is every
tensor in layer order (each convolution's weight then bias, each PReLU's slopes) as
little-endian f32.
"""
import pickle
from collections import OrderedDict
import sys
import zipfile

import numpy as np

DENOISE = 0.5


def load(path):
    archive = zipfile.ZipFile(path)
    prefix = archive.namelist()[0].split("/")[0]

    def rebuild(storage, offset, size, stride, *_):
        return np.lib.stride_tricks.as_strided(
            storage[offset:], shape=size, strides=[s * storage.itemsize for s in stride]
        ).copy()

    class Unpickler(pickle.Unpickler):
        def find_class(self, module, name):
            if (module, name) == ("torch._utils", "_rebuild_tensor_v2"):
                return rebuild
            if (module, name) == ("torch", "FloatStorage"):
                return np.float32
            if (module, name) == ("collections", "OrderedDict"):
                return OrderedDict
            raise pickle.UnpicklingError(f"unexpected {module}.{name}")

        def persistent_load(self, pid):
            _, dtype, key, _, _ = pid
            return np.frombuffer(archive.read(f"{prefix}/data/{key}"), dtype=dtype)

    state = Unpickler(archive.open(f"{prefix}/data.pkl")).load()
    return state.get("params", state)


def main():
    plain, denoising, out = sys.argv[1:4]
    a, b = load(plain), load(denoising)
    layer = lambda key: (int(key.split(".")[1]), key.endswith("bias"))
    with open(out, "wb") as f:
        for key in sorted(a, key=layer):
            blended = (1 - DENOISE) * a[key] + DENOISE * b[key]
            f.write(blended.astype("<f4").tobytes())


if __name__ == "__main__":
    main()
