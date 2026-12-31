"""Upscale a PNG with a Real-ESRGAN model (CPU or CUDA), tiled to bound memory.

Usage:
  python tools/hd/upscale.py --weights RealESRGAN_x2plus.pth --arch rrdb --scale 2 \
      --input in.png --output out.png [--tile 256] [--overlap 16] [--device cpu|cuda]

The model definitions mirror the official Real-ESRGAN inference code so the
official .pth checkpoints load directly (no basicsr dependency).
"""

import argparse
import time

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F
from PIL import Image


class ResidualDenseBlock(nn.Module):
    def __init__(self, num_feat=64, num_grow_ch=32):
        super().__init__()
        self.conv1 = nn.Conv2d(num_feat, num_grow_ch, 3, 1, 1)
        self.conv2 = nn.Conv2d(num_feat + num_grow_ch, num_grow_ch, 3, 1, 1)
        self.conv3 = nn.Conv2d(num_feat + 2 * num_grow_ch, num_grow_ch, 3, 1, 1)
        self.conv4 = nn.Conv2d(num_feat + 3 * num_grow_ch, num_grow_ch, 3, 1, 1)
        self.conv5 = nn.Conv2d(num_feat + 4 * num_grow_ch, num_feat, 3, 1, 1)
        self.lrelu = nn.LeakyReLU(negative_slope=0.2, inplace=True)

    def forward(self, x):
        x1 = self.lrelu(self.conv1(x))
        x2 = self.lrelu(self.conv2(torch.cat((x, x1), 1)))
        x3 = self.lrelu(self.conv3(torch.cat((x, x1, x2), 1)))
        x4 = self.lrelu(self.conv4(torch.cat((x, x1, x2, x3), 1)))
        x5 = self.conv5(torch.cat((x, x1, x2, x3, x4), 1))
        return x5 * 0.2 + x


class RRDB(nn.Module):
    def __init__(self, num_feat, num_grow_ch=32):
        super().__init__()
        self.rdb1 = ResidualDenseBlock(num_feat, num_grow_ch)
        self.rdb2 = ResidualDenseBlock(num_feat, num_grow_ch)
        self.rdb3 = ResidualDenseBlock(num_feat, num_grow_ch)

    def forward(self, x):
        out = self.rdb3(self.rdb2(self.rdb1(x)))
        return out * 0.2 + x


class RRDBNet(nn.Module):
    def __init__(self, scale=2, num_feat=64, num_block=23, num_grow_ch=32):
        super().__init__()
        self.scale = scale
        num_in_ch = 3 * 4 if scale == 2 else 3
        self.conv_first = nn.Conv2d(num_in_ch, num_feat, 3, 1, 1)
        self.body = nn.Sequential(*[RRDB(num_feat, num_grow_ch) for _ in range(num_block)])
        self.conv_body = nn.Conv2d(num_feat, num_feat, 3, 1, 1)
        self.conv_up1 = nn.Conv2d(num_feat, num_feat, 3, 1, 1)
        self.conv_up2 = nn.Conv2d(num_feat, num_feat, 3, 1, 1)
        self.conv_hr = nn.Conv2d(num_feat, num_feat, 3, 1, 1)
        self.conv_last = nn.Conv2d(num_feat, 3, 3, 1, 1)
        self.lrelu = nn.LeakyReLU(negative_slope=0.2, inplace=True)

    def forward(self, x):
        if self.scale == 2:
            feat = F.pixel_unshuffle(x, 2)
        else:
            feat = x
        feat = self.conv_first(feat)
        feat = feat + self.conv_body(self.body(feat))
        feat = self.lrelu(self.conv_up1(F.interpolate(feat, scale_factor=2, mode="nearest")))
        feat = self.lrelu(self.conv_up2(F.interpolate(feat, scale_factor=2, mode="nearest")))
        return self.conv_last(self.lrelu(self.conv_hr(feat)))


class SRVGGNetCompact(nn.Module):
    def __init__(self, num_feat=64, num_conv=32, scale=4):
        super().__init__()
        self.scale = scale
        body = [nn.Conv2d(3, num_feat, 3, 1, 1), nn.PReLU(num_feat)]
        for _ in range(num_conv):
            body += [nn.Conv2d(num_feat, num_feat, 3, 1, 1), nn.PReLU(num_feat)]
        body.append(nn.Conv2d(num_feat, 3 * scale * scale, 3, 1, 1))
        self.body = nn.ModuleList(body)
        self.upsampler = nn.PixelShuffle(scale)

    def forward(self, x):
        out = x
        for layer in self.body:
            out = layer(out)
        return self.upsampler(out) + F.interpolate(x, scale_factor=self.scale, mode="nearest")


def load_model(weights, arch, scale, device):
    checkpoint = torch.load(weights, map_location="cpu", weights_only=True)
    state = checkpoint.get("params_ema") or checkpoint.get("params") or checkpoint
    if arch == "rrdb":
        model = RRDBNet(scale=scale)
    elif arch == "compact":
        model = SRVGGNetCompact(scale=scale, num_conv=32, num_feat=64)
    else:
        raise SystemExit(f"unknown arch {arch}")
    model.load_state_dict(state, strict=True)
    return model.eval().to(device)


def upscale_tiled(model, img, scale, tile, overlap, device, even=False):
    """img: float tensor 1x3xHxW in [0,1]; returns 1x3x(H*scale)x(W*scale)."""
    _, _, height, width = img.shape
    out = torch.zeros((1, 3, height * scale, width * scale), dtype=torch.float32, device=device)
    total = ((height + tile - 1) // tile) * ((width + tile - 1) // tile)
    done = 0
    started = time.time()
    for y0 in range(0, height, tile):
        y1 = min(y0 + tile, height)
        iy0 = max(0, y0 - overlap)
        iy1 = min(height, y1 + overlap)
        for x0 in range(0, width, tile):
            x1 = min(x0 + tile, width)
            ix0 = max(0, x0 - overlap)
            ix1 = min(width, x1 + overlap)
            patch = img[:, :, iy0:iy1, ix0:ix1]
            ph, pw = patch.shape[-2:]
            if even and (ph % 2 or pw % 2):
                pad_h, pad_w = ph % 2, pw % 2
                patch = F.pad(patch, (0, pad_w, 0, pad_h), mode="replicate")
            with torch.inference_mode():
                result = model(patch.to(device)).clamp(0, 1).cpu()
            oy = (y0 - iy0) * scale
            ox = (x0 - ix0) * scale
            out[:, :, y0 * scale : y1 * scale, x0 * scale : x1 * scale] = result[
                :, :, oy : oy + (y1 - y0) * scale, ox : ox + (x1 - x0) * scale
            ]
            done += 1
            elapsed = time.time() - started
            print(f"  tile {done}/{total}  {elapsed:.0f}s", flush=True)
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--weights", required=True)
    parser.add_argument("--arch", choices=["rrdb", "compact"], default="rrdb")
    parser.add_argument("--scale", type=int, default=2)
    parser.add_argument("--input", required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--tile", type=int, default=256)
    parser.add_argument("--overlap", type=int, default=16)
    parser.add_argument("--device", default="cpu")
    parser.add_argument("--threads", type=int, default=0)
    args = parser.parse_args()

    if args.threads:
        torch.set_num_threads(args.threads)
    device = torch.device(args.device)
    model = load_model(args.weights, args.arch, args.scale, device)
    src = np.asarray(Image.open(args.input).convert("RGB"), dtype=np.float32) / 255.0
    img = torch.from_numpy(src).permute(2, 0, 1).unsqueeze(0)
    started = time.time()
    result = upscale_tiled(
        model,
        img,
        args.scale,
        args.tile,
        args.overlap,
        device,
        even=(args.arch == "rrdb" and args.scale == 2),
    )
    out = (result.squeeze(0).permute(1, 2, 0).numpy() * 255.0 + 0.5).astype(np.uint8)
    Image.fromarray(out, "RGB").save(args.output)
    print(f"wrote {args.output} {out.shape[1]}x{out.shape[0]} in {time.time() - started:.0f}s")


if __name__ == "__main__":
    main()
