// Runs Python code that can use what earlier calls have loaded, and shows its plots.

import { assertEqual, extension } from "sepulkit";

/**
 * Each line that it gets is code, as JSON, and each line that it writes is what came of it. So everything
 * else that Python prints has to go somewhere else first.
 */
const LOOP = `
import base64, io, json, os, sys, tempfile, traceback
calls, answers = os.fdopen(os.dup(0)), os.fdopen(os.dup(1), "w")
printed = tempfile.TemporaryFile("w+", encoding="utf8", errors="replace")
os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
os.dup2(printed.fileno(), 1)
os.dup2(printed.fileno(), 2)
names = {}
for call in calls:
    printed.seek(0)
    printed.truncate()
    images = []
    try:
        exec(json.loads(call), names)
        plots = sys.modules.get("matplotlib.pyplot")
        for number in plots.get_fignums() if plots else []:
            image = io.BytesIO()
            plots.figure(number).savefig(image, format="png")
            images.append(base64.b64encode(image.getvalue()).decode())
            plots.close(number)
    except BaseException:
        traceback.print_exc()
    printed.seek(0)
    print(json.dumps({"text": printed.read(), "images": images}), file=answers, flush=True)
`;

export default extension({
  name: "repl",
  description: "Python that keeps its variables between calls, for data that takes long to load.",
  needs: { programs: { python: "Runs the Python code of agents in the folder of their session" } },

  tools: {
    python: {
      description:
        "Runs Python code. Returns what it prints, and its plots of matplotlib. Variables and imports are still there in the next call, unless it comes more than 30 minutes later.",
      parameters: {
        code: { type: "string" },
        seconds: { type: "integer", description: "How long it may take, 60 if you leave it out", optional: true },
      },
      async run({ code, seconds }, { session }) {
        // The first call starts it, and the next ones get the same one. On Linux and macOS, it's mostly
        // called `python3`.
        const python = await session.start("python", ["-X", "utf8", "-u", "-c", LOOP], {
          minutes: 30,
          env: { MPLBACKEND: "Agg" },
        });
        await python.write(`${JSON.stringify(code)}\n`);
        const answer = JSON.parse(await python.readLine({ seconds })) as { text: string; images: string[] };
        return { ...answer, text: answer.text.trimEnd() || "It has printed nothing." };
      },
    },
  },

  tests: {
    async "the code arrives as one line"({ call, fake }) {
      const heard: unknown[] = [];
      fake.start("python", (line) => {
        heard.push(JSON.parse(line));
        return `${JSON.stringify({ text: "3\n", images: [] })}\n`;
      });
      assertEqual(await call("python", { code: "a = 1\nprint(a + 2)" }), "3");
      assertEqual(heard, ["a = 1\nprint(a + 2)"]);
    },
  },
});
