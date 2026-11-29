"""Picture quality of benchmark clips against a lossless reference (ADR-040).

    python -I quality.py measure RESULTS... [--only-last] [--frames 600]
    python -I quality.py check RESULTS

RESULTS is a folder written by `otomachi-bench run ... --keep-clips`. Every
clip frame shows the number of the workload frame it holds, so the workload
draws exactly those pictures again (`gpu-workload --reference`) and each clip
frame is compared with its own original. Repeated or skipped frames therefore
do not count against quality; the benchmark reports them separately.

VMAF, PSNR-Y and SSIM judge brightness. Colour is judged apart, at full
resolution against the original: a clip stores colour at half resolution, and
comparing at that size would favour whichever recorder halved it with the same
filter as the reference.

`measure` writes quality.json in each folder. `check` shows the measure can be
trusted on that folder: a lossless copy must score as identical, and moving
the reference by one frame or two pixels must score clearly worse.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKLOAD = ROOT / "target" / "release" / "gpu-workload.exe"
FPS = 60
# The marker strip (the top 1/20) is left out: it is not part of the picture.
TOP = 56
# The candidates a recorder may use to turn RGB into the clip's YUV.
COLORS = [("bt709", "tv"), ("bt601", "tv"), ("bt709", "pc"), ("bt601", "pc")]


def tool(name):
    folder = os.environ.get("OTOMACHI_FFMPEG_DIR")
    return str(Path(folder) / name) if folder else name


def run(command, **options):
    result = subprocess.run(command, capture_output=True, **options)
    if result.returncode != 0:
        sys.exit(f"{Path(command[0]).name} failed:\n{result.stderr.decode(errors='replace')[-3000:]}")
    return result


class Clip:
    def __init__(self, path, scenario, trial, save):
        report = save["clip"]
        self.path = path
        self.condition = trial["condition"]
        self.repetition = trial["repetition"]
        self.load = next(l for l in scenario["loads"] if l["name"] == trial["load"])
        self.seed = scenario["seed"]
        self.iterations = trial["workload"]["iterations"]
        self.size = (trial["workload"]["width"], trial["workload"]["height"])
        self.kbps = scenario["engine"]["bitrate_kbps"]
        self.markers = report["markers"]
        if report["sequence"]["unreadable"] or len(self.markers) != report["video_frames"]:
            sys.exit(f"{path}: some frames cannot be matched with their original")

    def window(self, span):
        """Clip frames showing `span` consecutive source frames, near the end:
        one whole period of the scene, whenever the clip started."""
        start = self.markers[-1] - span - 4
        inside = [i for i, n in enumerate(self.markers) if start <= n < start + span]
        if start < self.markers[0] or not inside:
            sys.exit(f"{self.path}: shorter than {span} source frames")
        return inside[0], inside[-1]

    def reference_command(self, numbers, folder):
        listing = folder / "frames.txt"
        listing.write_text("\n".join(map(str, numbers)), encoding="ascii")
        command = [str(WORKLOAD), "--reference", str(listing), "--seed", str(self.seed),
                   "--width", str(self.size[0]), "--height", str(self.size[1]),
                   "--adapter", self.load["adapter"], "--iterations", str(self.iterations)]
        if self.load.get("scene"):
            command += ["--scene", self.load["scene"]]
        return command

    def raw_input(self):
        return ["-f", "rawvideo", "-pix_fmt", "bgra", "-s", f"{self.size[0]}x{self.size[1]}",
                "-r", str(FPS), "-i", "pipe:0"]


def crop(size, shift=0):
    # Even numbers keep the chroma planes aligned.
    return f"crop={size[0] - 4}:{size[1] - TOP - 4}:{shift}:{TOP}"


def convert(color):
    matrix, rng = color
    return (f"scale=in_range=pc:out_color_matrix={matrix}:out_range={rng}:out_chroma_loc=left:"
            "flags=bicubic+accurate_rnd+full_chroma_int,format=yuv420p")


# Both inputs get the same labels and timestamps, so FFmpeg converts neither.
SAME = "settb=1/60,setpts=N,setparams=colorspace=bt709:range=tv"


def graph(clip, select, color, metric, shift=0):
    return (f"[1:v]select='{select}',{SAME},{crop(clip.size)}[d];"
            f"[0:v]{convert(color)},{SAME},{crop(clip.size, shift)}[r];[d][r]{metric}")


def psnr(clip, frames, numbers, color, folder, shift=0):
    """Mean PSNR of clip frames `frames` against source frames `numbers`."""
    pictures = run(clip.reference_command(numbers, folder)).stdout
    select = "+".join(f"eq(n\\,{i})" for i in frames)
    result = run([tool("ffmpeg"), "-hide_banner", "-nostats", *clip.raw_input(), "-i", str(clip.path),
                  "-lavfi", graph(clip, select, color, "psnr", shift), "-f", "null", "-"], input=pictures)
    found = re.search(r"PSNR y:(\S+) u:(\S+) v:(\S+) average:(\S+)", result.stderr.decode(errors="replace"))
    return {name: float(value) for name, value in zip(("y", "u", "v", "average"), found.groups())}


def samples(first, last, count=6):
    return [first + (last - first) * k // (count - 1) for k in range(count)]


def detect_color(clip, first, last, folder):
    frames = samples(first, last)
    numbers = [clip.markers[i] for i in frames]
    scores = {color: psnr(clip, frames, numbers, color, folder) for color in COLORS}
    best = max(scores, key=lambda c: scores[c]["average"])
    return best, {" ".join(c): s for c, s in scores.items()}


def probe(path):
    tags = json.loads(run([tool("ffprobe"), "-v", "error", "-select_streams", "v:0", "-of", "json",
                           "-show_entries", "stream=codec_name,profile,color_range,color_space,"
                           "color_transfer,color_primaries:packet=size", str(path)]).stdout)
    stream = {k: v for k, v in tags["streams"][0].items()}
    return stream, [int(p["size"]) for p in tags["packets"]]


def vmaf(clip, first, last, color, folder, reference_numbers=None):
    numbers = reference_numbers or clip.markers[first:last + 1]
    metric = ("libvmaf=model=version=vmaf_v0.6.1\\\\:name=vmaf|version=vmaf_v0.6.1neg\\\\:name=vmaf_neg:"
              "feature=name=psnr|name=float_ssim:log_fmt=json:log_path=vmaf.json:"
              f"n_threads={max(2, (os.cpu_count() or 4) // 2)}")
    source = subprocess.Popen(clip.reference_command(numbers, folder), stdout=subprocess.PIPE)
    select = f"between(n\\,{first}\\,{last})"
    result = subprocess.run([tool("ffmpeg"), "-hide_banner", "-v", "error", *clip.raw_input(),
                             "-i", str(clip.path.resolve()), "-lavfi", graph(clip, select, color, metric),
                             "-f", "null", "-"], stdin=source.stdout, capture_output=True, cwd=folder)
    source.stdout.close()
    if source.wait() != 0 or result.returncode != 0:
        sys.exit(f"measuring {clip.path} failed:\n{result.stderr.decode(errors='replace')[-3000:]}")
    log = json.loads((folder / "vmaf.json").read_text(encoding="utf-8"))
    if len(log["frames"]) != last - first + 1:
        sys.exit(f"{clip.path}: compared {len(log['frames'])} of {last - first + 1} frames")
    out = {}
    # libvmaf's psnr_cb and psnr_cr are left out: see `full_colour`.
    for name in ("vmaf", "vmaf_neg", "psnr_y", "float_ssim"):
        values = sorted(f["metrics"][name] for f in log["frames"])
        out[name] = {"mean": sum(values) / len(values), "p1": values[len(values) // 100], "min": values[0]}
    return out


def full_colour(clip, first, last, matrix_range, folder, count=24):
    """Colour against the original at full resolution, on `count` frames of the
    window, with the clip's colour enlarged as players do (two common filters).
    No halving filter is taken as the truth."""
    matrix, rng = matrix_range
    frames = samples(first, last, count)
    pictures = run(clip.reference_command([clip.markers[i] for i in frames], folder)).stdout
    select = "+".join(f"eq(n\\,{i})" for i in frames)
    exact = "accurate_rnd+full_chroma_int"
    out = {}
    for upscale in ("bilinear", "bicubic"):
        enlarge = f"in_color_matrix={matrix}:in_range={rng}:in_chroma_loc=left:flags={upscale}+{exact}"
        paths = {
            "yuv": (f"scale=in_range=pc:out_color_matrix={matrix}:out_range={rng}:flags=bicubic+{exact},"
                    "format=yuv444p",
                    f"scale={enlarge}:out_color_matrix={matrix}:out_range={rng},format=yuv444p"),
            "rgb": ("format=gbrp", f"scale={enlarge}:out_range=pc,format=gbrp"),
        }
        scores = {}
        for space, (reference, decoded) in paths.items():
            tags = ",setparams=colorspace=bt709:range=tv" if space == "yuv" else ""
            filters = (f"[1:v]select='{select}',{decoded},settb=1/60,setpts=N{tags},{crop(clip.size)}[d];"
                       f"[0:v]{reference},settb=1/60,setpts=N{tags},{crop(clip.size)}[r];[d][r]psnr")
            result = run([tool("ffmpeg"), "-hide_banner", "-nostats", *clip.raw_input(), "-i", str(clip.path),
                          "-lavfi", filters, "-f", "null", "-"], input=pictures)
            line = re.search(r"PSNR (.+)", result.stderr.decode(errors="replace")).group(1)
            scores[space] = {k: float(v) for k, v in (part.split(":") for part in line.split())}
        out[upscale] = {"u": scores["yuv"]["u"], "v": scores["yuv"]["v"], "rgb": scores["rgb"]["average"]}
    return out


def clips_of(results, only_last):
    data = json.loads((results / "results.json").read_text(encoding="utf-8"))
    for trial in data["trials"]:
        saves = trial["saves"][-1:] if only_last else trial["saves"]
        folder = results / f"{trial['load']}-{trial['condition']}-{trial['repetition']}"
        files = {p.stat().st_size: p for p in folder.rglob("*.mp4")}
        for save in saves:
            path = files.get(save["clip"]["bytes"])
            if path is None:
                sys.exit(f"{folder}: a clip is missing (run the benchmark with --keep-clips)")
            yield Clip(path, data["scenario"], trial, save)


def measure(results, span, only_last):
    out = []
    for clip in clips_of(results, only_last):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            first, last = clip.window(span)
            color, colors = detect_color(clip, first, last, folder)
            stream, sizes = probe(clip.path)
            frames = last - first + 1
            row = {"condition": clip.condition, "repetition": clip.repetition, "load": clip.load["name"],
                   "clip": clip.path.name, "target_kbps": clip.kbps, "frames": frames,
                   "video_kbps": sum(sizes[first:last + 1]) * 8 * FPS / frames / 1000,
                   "tags": stream, "color": " ".join(color), "color_psnr": colors,
                   **vmaf(clip, first, last, color, folder),
                   "full_colour": full_colour(clip, first, last, color, folder)}
        out.append(row)
        print(f"{clip.condition}{clip.repetition} {clip.load['name']} {row['video_kbps']:7.0f} kbps "
              f"{row['color']}: VMAF {row['vmaf']['mean']:.2f} (p1 {row['vmaf']['p1']:.2f}) "
              f"NEG {row['vmaf_neg']['mean']:.2f} PSNR-Y {row['psnr_y']['mean']:.2f} "
              f"SSIM {row['float_ssim']['mean']:.4f} colour RGB "
              f"{row['full_colour']['bilinear']['rgb']:.2f}/{row['full_colour']['bicubic']['rgb']:.2f}", flush=True)
    (results / "quality.json").write_text(json.dumps(out, indent=1), encoding="utf-8")


def check(results, span):
    for clip in list(clips_of(results, True)):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            first, last = clip.window(span)
            color, colors = detect_color(clip, first, last, folder)
            print(f"{clip.condition}{clip.repetition} {clip.path.name}")
            for name, score in colors.items():
                print(f"  {name:9} PSNR y {score['y']:.2f} u {score['u']:.2f} v {score['v']:.2f}")
            frames = samples(first, last)
            right = [clip.markers[i] for i in frames]
            for label, numbers, shift in (("its own frame", right, 0),
                                          ("the next source frame", [n + 1 for n in right], 0),
                                          ("two pixels to the side", right, 2)):
                print(f"  against {label}: PSNR {psnr(clip, frames, numbers, color, folder, shift)['average']:.2f}")
            # A lossless copy of the reference, measured the same way.
            lossless = folder / "lossless.mp4"
            numbers = clip.markers[first:last + 1]
            pictures = run(clip.reference_command(numbers, folder)).stdout
            run([tool("ffmpeg"), "-hide_banner", "-v", "error", *clip.raw_input(), "-vf",
                 f"{convert(color)},setparams=colorspace=bt709:range=tv", "-c:v", "libx264", "-qp", "0",
                 "-preset", "ultrafast", str(lossless)], input=pictures)
            del pictures
            copy = clip.__class__.__new__(clip.__class__)
            copy.__dict__ = {**clip.__dict__, "path": lossless}
            score = vmaf(copy, 0, len(numbers) - 1, color, folder, reference_numbers=numbers)
            print(f"  lossless copy: VMAF {score['vmaf']['mean']:.2f} PSNR-Y {score['psnr_y']['mean']:.2f} "
                  f"(min {score['psnr_y']['min']:.2f}) SSIM {score['float_ssim']['mean']:.5f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["measure", "check"])
    parser.add_argument("results", nargs="+", type=Path)
    parser.add_argument("--frames", type=int, default=600, help="source frames compared (one period)")
    parser.add_argument("--only-last", action="store_true", help="only the last clip of each trial")
    args = parser.parse_args()
    for results in args.results:
        if args.command == "measure":
            measure(results.resolve(), args.frames, args.only_last)
        else:
            check(results.resolve(), args.frames)


if __name__ == "__main__":
    main()
