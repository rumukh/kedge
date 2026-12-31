import { assertEqual, extension } from "sepulkit";

// While real agents are tried out on the computer of somebody who works there, nothing may open a window, use their own
// browser, or end programs of others. Each reason also says what's possible, so that it doesn't mislead the agent.
const WINDOW = "this would open a window, and somebody works at this computer. A browser without a window is fine";
const OWN = "this is about the user's own browser. Another one without a window is fine";
const forbidden: [RegExp, string][] = [
  [/\bStart-Process\b|\bsaps\b|(^|[;&|({]\s*)start\s|\bcmd(\.exe)?\s+\/c\s+start\b/i, WINDOW],
  [/\bexplorer(\.exe)?\b|\bInvoke-Item\b|(^|[;&|({]\s*)ii\s|\brundll32\b|\bmshta\b|\b[wc]script\b|Shell\.Application|WScript\.Shell/i, WINDOW],
  [/--headed\b|\bheadless["']?\s*[:=]\s*(false|0|\$false)\b|--ui\b|\bcodegen\b|show-report/i, WINDOW],
  [/playwright-cli(\.\w+)?\s+(-\S+\s+)*show\b|\bagent-browser(\.exe)?\s.*(\bdashboard\b|\binspect\b)/i, WINDOW],
  [/playwright-cli(\.\w+)?\s+(-\S+\s+)*attach\b|\bagent-browser(\.exe)?\s.*(--auto-connect|--profile|--cdp|\bconnect\b)/i, OWN],
  [/\bkill-all\b|\btaskkill\b|\bStop-Process\b.*-Name\b|\bpkill\b|\bkillall\b/i, "this could also end programs of others"],
  // Another agent could have a model that costs more than the whole trial may.
  [/\bsepulkit(\.exe)?\s+(-\S+\s+)*(new|prompt|open|model|models|automation|automations|resume|allow-all|yolo|settings)\b(?![\s\S]*(--model|-m)[ =]gpt-6-luna\b)/i, "other agents can only have `--model gpt-6-luna` here"],
];

const reason = (text: string): string | undefined => {
  // To read how something works is always fine.
  const rest = text.replace(/\bsepulkit(\.exe)?(\s+[\w-]+)?\s+(--help|-h)\b/gi, "");
  for (const [pattern, what] of forbidden) if (pattern.test(rest)) return what;
  // Without a folder of its own, it could also be the user's profile.
  if (/\b(chrome|msedge|firefox)\.exe\b/i.test(rest) && !(/--headless/.test(rest) && /--user-data-dir/.test(rest)))
    return `${WINDOW}, with \`--headless\` and a new folder as \`--user-data-dir\` in the same command`;
  return undefined;
};

export default extension({
  name: "guard",
  description: "Keeps windows off the screen of whoever works here while agents are tried out",
  needs: { conversation: "It looks at each command before it runs" },
  hooks: {
    beforeCall({ tool, input }) {
      const text = tool === "shell" ? String(input.command) : tool === "read" ? "" : JSON.stringify(input);
      const what = reason(text);
      if (what) return { deny: `Not run, because ${what}.` };
    },
  },
  tests: {
    async "stops what would open a window"({ hooks }) {
      const bad = [
        "Start-Process http://localhost:4173", "start chrome", "npm i; start http://x", "ii out.png", "playwright-cli open x --headed",
        "playwright-cli -s=a show", "playwright-cli kill-all", "agent-browser --auto-connect open x", "& 'C:\\x\\chrome.exe' http://x", "& 'C:\\x\\chrome.exe' --headless=new http://x",
        "node -e \"chromium.launch({ headless: false })\"", "cmd /c start http://x", "sepulkit new --model claude-opus-5.6 'look'",
        "sepulkit new --help; sepulkit new 'look'",
      ];
      for (const command of bad) assertEqual([command, !!(await hooks.beforeCall({ tool: "shell", input: { command } }))?.deny], [command, true]);
    },
    async "leaves the rest alone"({ hooks }) {
      const good = [
        "npm start", "npm run start", "playwright-cli open http://localhost:4173 --browser=chrome; Wait-Event", "sepulkit web http://localhost:4173",
        "agent-browser open http://localhost:4173", "playwright-cli screenshot --filename=start.png", "& 'C:\\x\\chrome.exe' --headless=new --user-data-dir=C:\\y http://x",
        "Get-Content index.html | Select-String start", "playwright-cli close", "sepulkit new --model gpt-6-luna 'try it out'",
        "sepulkit new --help; sepulkit model --help", "browser open http://localhost:4173", "browser look start",
      ];
      for (const command of good) assertEqual([command, (await hooks.beforeCall({ tool: "shell", input: { command } }))?.deny], [command, undefined]);
    },
  },
});
