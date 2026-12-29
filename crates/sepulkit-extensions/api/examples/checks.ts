import { assertEqual, column, extension, link, markdown, secret, table, text } from "sepulkit";
import type { Session } from "sepulkit";

interface Check {
  name: string;
  state: string;
  url: string;
}

const API = "https://api.github.com";

/** What GitHub knows about the current commit. */
async function load(session: Session): Promise<Check[]> {
  const git = async (...args: string[]) => {
    const { exitCode, stdout, stderr } = await session.run("git", args);
    if (exitCode !== 0) throw new Error(`git ${args[0]} failed: ${stderr.trim()}`);
    return stdout.trim();
  };
  const commit = await git("rev-parse", "HEAD");
  const remote = await git("remote", "get-url", "origin");
  const repository = /github\.com[:/](.+?)(?:\.git)?$/.exec(remote)?.[1];
  if (!repository) throw new Error("This folder has no repository on GitHub.");

  const response = await fetch(`${API}/repos/${repository}/commits/${commit}/check-runs`, {
    headers: { authorization: `Bearer ${secret("GITHUB_TOKEN")}` },
  });
  if (response.status === 404 || response.status === 422) return [];
  if (!response.ok) throw new Error(`GitHub says ${response.status}.`);
  const { check_runs } = await response.json();
  return check_runs.map((run: any) => ({
    name: run.name,
    state: run.conclusion ?? run.status,
    url: run.html_url,
  }));
}

const tones = { success: "good", failure: "bad", cancelled: "muted", skipped: "muted" } as const;
const toneOf = (state: string) => tones[state as keyof typeof tones] ?? "warning";

export default extension({
  name: "checks",
  description: "Shows the state of the GitHub checks for the current commit.",
  needs: {
    programs: { git: "Finds out which repository and commit you work on" },
    network: { "api.github.com": "Reads the state of the checks" },
    secrets: {
      GITHUB_TOKEN: { server: "api.github.com", why: "GitHub only shows the checks with it" },
    },
  },
  sessionState: { checks: [] as Check[], problem: "", hasLoaded: false },

  tools: {
    state: {
      description: "Returns the state of the GitHub checks for the current commit.",
      readOnly: true,
      async run(_, { session }) {
        const checks = await load(session);
        if (checks.length === 0) return "GitHub has no checks for this commit. Was it pushed?";
        return {
          text: checks.map((check) => `${check.name}: ${check.state}`).join("\n"),
          view: markdown(checks.map((check) => `- **${check.name}**: ${check.state}`).join("\n")),
        };
      },
    },
  },

  panels: {
    main: {
      title: "Checks",
      refresh: {
        seconds: 30,
        async run({ session, sessionState }) {
          try {
            sessionState.checks = await load(session);
            sessionState.problem = "";
          } catch (error) {
            sessionState.problem = (error as Error).message;
          }
          sessionState.hasLoaded = true;
        },
      },
      view: ({ sessionState: { checks, problem, hasLoaded } }) =>
        column([
          problem && text(problem, { tone: "bad" }),
          table({
            id: "checks",
            items: checks,
            key: (check) => check.url,
            empty: hasLoaded ? "No checks for this commit" : "Loading...",
            columns: [
              { title: "Check", cell: (check) => link(check.name, check.url) },
              { title: "State", cell: (check) => text(check.state, { tone: toneOf(check.state) }) },
            ],
          }),
        ]),
    },
  },

  tests: {
    async "shows a failed check"({ call, fake, panel }) {
      fake.run("git rev-parse HEAD", { stdout: "abc\n" });
      fake.run("git remote get-url origin", { stdout: "git@github.com:me/it.git\n" });
      const run = { name: "test", status: "completed", conclusion: "failure", html_url: "https://a" };
      fake.fetch(`${API}/repos/me/it/commits/abc/check-runs`, { json: { check_runs: [run] } });
      assertEqual(await call("state", {}), "test: failure");
      const main = panel("main");
      await main.refresh();
      assertEqual(main.text.includes("failure"), true);
    },
    async "says what went wrong"({ fake, panel }) {
      fake.run("git rev-parse HEAD", { exitCode: 128, stderr: "not a git repository" });
      const main = panel("main");
      await main.refresh();
      assertEqual(main.text.split("\n")[0], "git rev-parse failed: not a git repository");
    },
  },
});
