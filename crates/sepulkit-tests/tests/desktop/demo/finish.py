"""Makes the animated pictures at the top of the README out of what `record_demo` has recorded.

    python finish.py RECORDED OUT

It adds the words above the window and hides the name of the account. Where people would only wait, the
time runs faster, and the clock shows that. Needs Python 3.10, Pillow 11, NumPy 2, and Segoe UI, which is
also in the window.
"""

import sys
from bisect import bisect_right
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont, _webp

# Everything has twice as many pixels as it's wide, for sharp screens.
SCALE = 2
STRIP = 56 * SCALE
RADIUS = 9 * SCALE
FAST = 3
# The most that anybody would watch, in seconds.
LONGEST = 40

COLOURS = {
    "light": {"text": "#1f2328", "muted": "#59636e", "line": "#d1d9e0", "now": "#1b6b86"},
    "dark": {"text": "#f0f6fc", "muted": "#9198a1", "line": "#3d444d", "now": "#5aa9c4"},
}


class Take:
    """The pictures of one recording, and what has happened when."""

    def __init__(self, folder):
        self.folder = folder
        self.times = sorted(int(file.stem) for file in folder.glob("*.png"))
        self.marks = {}
        for line in (folder / "marks.txt").read_text("utf-8").splitlines():
            at, what = line.split("\t")
            self.marks.setdefault(what, int(at) / 1000)
        self.last = None, None

    def number(self, second):
        """The picture that was on the screen in this second."""
        return self.times[max(bisect_right(self.times, second * 1000) - 1, 0)]

    def picture(self, number):
        if self.last[0] != number:
            picture = Image.open(self.folder / f"{number:07}.png").convert("RGB")
            hide_account(picture)
            self.last = number, picture
        return self.last[1]


def hide_account(picture):
    """It's at the bottom left, between a symbol and the word "Shortcuts"."""
    top, bottom = picture.height - 32 * SCALE, picture.height - 6 * SCALE
    around = picture.getpixel((30 * SCALE, top))
    ImageDraw.Draw(picture).rectangle((30 * SCALE, top, 84 * SCALE, bottom), fill=around)


def story(marks):
    """What to show: from when until when, in how many seconds, which of the four steps that is, and the
    words above it."""
    runs, asks, sent, panel = (marks[it] for it in ("the tests run", "the wish begins", "the wish", "the panel"))
    breaks, broken, back = (marks[it] for it in ("the second wish begins", "the broken version", "the way back"))
    sent_again, done, end = (marks[it] for it in ("the second wish", "the job is done", "the end"))
    return [
        (runs + 1.5, runs + 6, 4.5, 0, "An agent is busy with a long job."),
        (asks, sent + 0.4, 4, 1, "Meanwhile, you ask for a new panel."),
        (sent + 0.4, panel - 0.2, 1.5, 1, "Meanwhile, you ask for a new panel."),
        (panel - 0.2, panel + 4.8, 5, 1, "There it is, without a restart."),
        (breaks, sent_again + 0.4, 4, 2, "Now its next version is broken."),
        (sent_again + 0.4, broken - 0.2, 1.5, 2, "Now its next version is broken."),
        (broken - 0.2, back, min(back - broken + 0.2, 4), 2, "Now its next version is broken."),
        (back, back + 4.5, 4.5, 2, "The last good one comes back by itself."),
        (back + 4.5, done - 0.5, 1.5, 3, "And the job?"),
        (done - 0.5, min(end, done + 8), 8.5, 3, "It never stopped, and now it's done."),
    ]


class Look:
    def __init__(self, mode, size):
        self.colours = COLOURS[mode]
        self.width, self.height = size[0], size[1] + STRIP
        self.words = ImageFont.truetype("seguisb.ttf", 21 * SCALE)
        self.clock = ImageFont.truetype("segoeui.ttf", 15 * SCALE)
        # Drawn larger first, so that the corners get smooth.
        large = (size[0] * 2, size[1] * 2)
        inside, line = Image.new("L", large, 0), Image.new("L", large, 0)
        box = (0, 0, large[0] - 1, large[1] - 1)
        ImageDraw.Draw(inside).rounded_rectangle(box, RADIUS * 2, fill=255)
        ImageDraw.Draw(line).rounded_rectangle(box, RADIUS * 2, outline=255, width=2 * SCALE)
        self.inside, self.line = inside.resize(size, Image.LANCZOS), line.resize(size, Image.LANCZOS)

    def draw(self, picture, words, clock, is_fast, step, share):
        window = picture.copy()
        window.paste(self.colours["line"], mask=self.line)
        frame = Image.new("RGBA", (self.width, self.height), (0, 0, 0, 0))
        frame.paste(window, (0, STRIP), self.inside)
        draw = ImageDraw.Draw(frame)
        base, right = 27 * SCALE, self.width - SCALE
        draw.text((SCALE, base), words, font=self.words, fill=self.colours["text"], anchor="ls")
        draw.text((right, base), clock, font=self.clock, fill=self.colours["muted"], anchor="rs")
        if is_fast:
            for place in (0, 7 * SCALE):
                left, middle, half = right - 58 * SCALE + place, base - 5 * SCALE, 5 * SCALE
                corners = [(left, middle - half), (left + 7 * SCALE, middle), (left, middle + half)]
                draw.polygon(corners, fill=self.colours["now"])
        # Which of the four steps it is, and how far that one is.
        gap, top, bottom = 6 * SCALE, 41 * SCALE, 44 * SCALE - 1
        width = (self.width - 3 * gap) / 4
        for place in range(4):
            left = round(place * (width + gap))
            draw.rectangle((left, top, left + width - 1, bottom), fill=self.colours["line"])
            full = 1 if place < step else share if place == step else 0
            if full:
                draw.rectangle((left, top, left + round(width * full) - 1, bottom), fill=self.colours["now"])
        return frame


class Palette:
    """The same 256 colours for all pictures. Nobody sees a difference, and the file is a third smaller."""

    def __init__(self, frames):
        packed = np.concatenate([self.pack(frame) for frame in frames])
        colours, counts = np.unique(packed, return_counts=True)
        order = counts.argsort()[::-1]
        colours, weights = self.unpack(colours[order]), np.sqrt(counts[order])
        # Those that are there most stay exactly as they are. Most others are at the edges of letters.
        kept, others, weights = colours[:64], colours[64:], weights[64:]
        groups = others[np.linspace(0, len(others) - 1, 192).astype(int)]
        for _ in range(12):
            nearest = self.nearest(others, groups)
            for group in range(len(groups)):
                mine = nearest == group
                if mine.any():
                    groups[group] = np.average(others[mine], axis=0, weights=weights[mine])
        self.colours = np.vstack([kept, groups]).round()

    @staticmethod
    def pack(frame):
        return np.asarray(frame).reshape(-1, 4).copy().view(np.uint32).ravel()

    @staticmethod
    def unpack(colours):
        return colours.copy().view(np.uint8).reshape(-1, 4).astype(np.float32)

    @staticmethod
    def nearest(colours, among):
        parts = range(0, len(colours), 1024)
        distances = (((colours[at : at + 1024, None] - among[None]) ** 2).sum(2) for at in parts)
        return np.concatenate([it.argmin(1) for it in distances])

    def apply(self, frame):
        colours, places = np.unique(self.pack(frame), return_inverse=True)
        new = self.colours[self.nearest(self.unpack(colours), self.colours)]
        return Image.fromarray(new[places].astype(np.uint8).reshape(frame.height, frame.width, 4), "RGBA")


def clock(take, second):
    minutes, seconds = divmod(int(second - take.marks["the job begins"]), 60)
    return f"{minutes}:{seconds:02}"


def plan(take):
    """Says for each picture when it comes, in seconds, and what's in it. The last one only says when all
    of it is over."""
    parts = story(take.marks)
    lengths = [sum(part[2] for part in parts if part[3] == step) for step in range(4)]
    now, passed, pictures = 0.0, [0.0] * 4, []
    for start, end, length, step, words in parts:
        speed = (end - start) / length
        is_fast = speed > FAST
        # Nearly everything changes there, and nobody can read it anyway.
        count = round(length * (8 if is_fast else 15))
        for number in range(count):
            at = number / count * length
            second = start + at * speed
            share = round((passed[step] + at) / lengths[step], 2)
            picture = take.number(second), words, clock(take, second), is_fast, step, share
            if not pictures or pictures[-1][1] != picture:
                pictures.append((now + at, picture))
        now += length
        passed[step] += length
    assert now <= LONGEST, f"it takes {now} s"
    return pictures + [(now, None)]


def make(take, mode, out):
    pictures = plan(take)
    look = Look(mode, take.picture(take.times[0]).size)
    draw = lambda picture: look.draw(take.picture(picture[0]), *picture[1:])
    palette = Palette([draw(picture) for _, picture in pictures[:-1:12]])
    encoder = _webp.WebPAnimEncoder((look.width, look.height), 0, 0, 1, 9, 45, 0, 0)
    for at, picture in pictures:
        frame = palette.apply(draw(picture)).getim() if picture else None
        encoder.add(frame, round(at * 1000), True, 70, 100, 6)
    data = encoder.assemble("", b"", b"")
    out.write_bytes(data)
    size = f"{look.width} × {look.height}, {len(data) / 1e6:.2f} MB"
    length = f"{pictures[-1][0]:.1f} s of {clock(take, take.marks['the end'])}"
    print(f"{out.name}: {length}, {len(pictures) - 1} pictures, {size}")


def still(take, out):
    """For people who don't want anything to move. GitHub can't choose one that also fits to light or
    dark, so it has a background of its own."""
    look = Look("dark", take.picture(take.times[0]).size)
    second = take.marks["the way back"] + 2.5
    words = "The broken version is gone, and the last good one is back."
    picture = look.draw(take.picture(take.number(second)), words, clock(take, second), False, 2, 1)
    edge = 16 * SCALE
    size = look.width + 2 * edge, look.height + 2 * edge
    frame = Image.new("RGBA", size, "#0d1117")
    frame.alpha_composite(picture, (edge, edge))
    frame.convert("RGB").quantize(256, dither=Image.Dither.NONE).save(out, optimize=True)


def main():
    recorded, out = Path(sys.argv[1]), Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    for mode in COLOURS:
        if (recorded / mode).exists():
            take = Take(recorded / mode)
            make(take, mode, out / f"demo-{mode}.webp")
            if mode == "dark":
                still(take, out / "demo-still.png")


main()