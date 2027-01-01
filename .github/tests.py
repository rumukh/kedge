"""Runs the test programs that Cargo has built, several of them at once.

    cargo test --workspace --locked --no-run --message-format=json-render-diagnostics > built.json
    python .github/tests.py rest built.json

`cargo test` runs one after the other, although most of them only wait. And CI has two computers for each system:
`app` is what works with all of Sepulkit, and `rest` is everything else that Cargo has built. So whatever is new gets
tested, too.
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time

APP = {"sepulkit-tests/all", "sepulkit-tests/desktop"}
# These take the longest. If one of them came last, everybody would wait for it.
FIRST = ["sepulkit-tools", "sepulkit-store", "sepulkit-supervisor", "sepulkit-extensions"]
AT_ONCE = {"app": 2, "rest": 3}
# The tests of the app mostly wait, so there can be more of them than processors.
THREADS = {"sepulkit-tests/all": "8"}
# In seconds. After that, something hangs, and nobody would see what it has said so far.
LONGEST = 30 * 60


def built(files):
    """All test programs, and the other programs by their names."""
    tests, others = {}, {}
    for file in files:
        with open(file, encoding="utf-8") as lines:
            for line in lines:
                it = json.loads(line) if line.startswith("{") else {}
                path = it.get("executable")
                if it.get("reason") != "compiler-artifact" or not path:
                    continue
                folder, name = os.path.dirname(it["manifest_path"]), it["target"]["name"]
                if not it["profile"]["test"]:
                    others[name] = path
                    continue
                name = f"{os.path.basename(folder)}/{name}"
                is_unit = it["target"]["kind"] != ["test"]
                tests[f"{name} (unit)" if is_unit else name] = (path, folder)
    return tests, others


def main():
    part, *files = sys.argv[1:]
    tests, others = built(files)
    missing = APP - tests.keys()
    assert part != "app" or not missing, f"{missing} isn't built"
    wanted = [name for name in tests if (name in APP) == (part == "app")]
    place = {name: number for number, name in enumerate(FIRST)}
    wanted.sort(key=lambda name: place.get(name.split("/")[0], len(FIRST)))
    environment = os.environ | {
        variable: others[name]
        for variable, name in [
            ("SEPULKIT_ENGINE", "sepulkit-engine"),
            ("SEPULKIT_BUILDER", "sepulkit-builder"),
        ]
        if name in others
    }
    waiting, failed, lock = iter(wanted), [], threading.Lock()

    def run(name):
        path, folder = tests[name]
        command = [path]
        if name in THREADS:
            command += ["--test-threads", THREADS[name]]
        begun = time.monotonic()
        with tempfile.TemporaryFile() as output:
            process = subprocess.Popen(
                command,
                cwd=folder,
                env=environment | {"CARGO_MANIFEST_DIR": folder},
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.STDOUT,
            )
            try:
                code = process.wait(LONGEST)
            except subprocess.TimeoutExpired:
                process.kill()
                code = "it takes too long"
            output.seek(0)
            said = output.read().decode("utf-8", "replace")
        seconds = round(time.monotonic() - begun)
        with lock:
            if code:
                print(f"{name}: FAILED after {seconds} s, see the end")
                failed.append((name, code, said))
            else:
                print(f"::group::{name}: ok, {seconds} s\n{said}\n::endgroup::")
            sys.stdout.flush()

    def work():
        while True:
            with lock:
                name = next(waiting, None)
            if name is None:
                return
            run(name)

    workers = [threading.Thread(target=work) for _ in range(AT_ONCE[part])]
    for worker in workers:
        worker.start()
    for worker in workers:
        worker.join()

    # What people look for comes last.
    for name, code, said in failed:
        print(f"\n===== {name} has failed ({code}) =====\n{said}")
    print(f"\n{len(wanted)} test programs, {len(failed)} failed")
    for name, _, said in failed:
        tests = re.findall(r"^test (\S+) .*FAILED", said, re.MULTILINE)
        print(f"- {name}: {', '.join(tests) or 'no test says so'}")
    sys.exit(bool(failed))


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    main()
