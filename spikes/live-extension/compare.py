"""What swapping adds to typing: compares the runs with swaps to the runs without.

    python compare.py <folder that measure.ps1 wrote>
"""

import csv
import math
import random
import sys

STILL = ["still", "still-2"]
TYPICAL = ["typical", "typical-2"]
LARGEST = ["largest"]


def load(path):
    """Returns (pressed, milliseconds to the screen) for each key, and when each version arrived.
    Times are microseconds since the start of the run."""
    images, pressed, arrived = [], [], []
    with open(path, newline="") as file:
        for row in csv.DictReader(file):
            at = float(row["from"])
            if row["kind"] == "image" and row["keys"]:
                images.append((at, int(row["keys"])))
            elif row["kind"] == "key":
                pressed.append(at)
            elif row["kind"] == "swap":
                arrived.append(at)
    # The strip counts all keys since the window opened. None was lost, so the last image tells how
    # many there were before the run.
    shown = images[-1][1] - len(pressed)
    keys = []
    for at, count in images:
        while shown < count:
            key = pressed[len(keys)]
            keys.append((key, (at - key) / 1000))
            shown += 1
    return keys, arrived


def rank(values, share):
    """Nearest rank, as in the measuring program."""
    return sorted(values)[max(1, math.ceil(share * len(values))) - 1]


def p99_of_random_blocks(blocks):
    chosen = random.choices(blocks, k=len(blocks))
    return rank([time for block in chosen for time in block], 0.99)


def blocks_of_5_seconds(runs):
    blocks = {}
    for run, (keys, _) in enumerate(runs):
        for at, time in keys:
            blocks.setdefault((run, at // 5e6), []).append(time)
    return list(blocks.values())


def around(keys, moments):
    """Keys pressed from 16 ms before to 18 ms after one of the moments. Choosing them by how long
    they waited would only find the slow ones."""
    near = lambda at: any(-16_000 <= at - moment < 18_000 for moment in moments)
    return [time for at, time in keys if near(at)]


def main(folder):
    random.seed(1)
    runs = {name: load(f"{folder}/{name}.csv") for name in STILL + TYPICAL + LARGEST}
    still = [runs[name] for name in STILL]
    without = [time for keys, _ in still for _, time in keys]
    print(f"no swaps, {len(without)} keys: p50 {rank(without, 0.5):.1f}, p99 {rank(without, 0.99):.1f} ms")

    for names in (TYPICAL, LARGEST):
        swapped = [runs[name] for name in names]
        times = [time for keys, _ in swapped for _, time in keys]
        first, second = blocks_of_5_seconds(swapped), blocks_of_5_seconds(still)
        differences = [p99_of_random_blocks(first) - p99_of_random_blocks(second) for _ in range(2000)]
        print(
            f"{names[0]}, {len(times)} keys: p50 {rank(times, 0.5):.1f}, p99 {rank(times, 0.99):.1f} ms. "
            f"p99 is {rank(times, 0.99) - rank(without, 0.99):+.1f} ms from no swaps, "
            f"95% range {rank(differences, 0.025):+.1f} to {rank(differences, 0.975):+.1f}"
        )
        near = [time for keys, arrived in swapped for time in around(keys, arrived)]
        # The same moments in the runs without swaps, moved a little each time.
        control = []
        for _, arrived in swapped:
            for _ in range(20):
                moved = random.uniform(0, 1.2e6)
                for keys, _ in still:
                    control += around(keys, [at + moved for at in arrived])
        mean = lambda values: sum(values) / len(values)
        print(
            f"    {len(near)} keys pressed around a swap: mean {mean(near):.1f} ms, p90 {rank(near, 0.9):.1f}. "
            f"At such moments without a swap: mean {mean(control):.1f}, p90 {rank(control, 0.9):.1f}"
        )


main(sys.argv[1])
