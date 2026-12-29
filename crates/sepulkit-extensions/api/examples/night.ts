import { assert, assertEqual, extension } from "sepulkit";

export default extension({
  name: "night",
  description: "A dark theme, and a question before agents touch the main branch.",
  needs: {
    conversation: "Looks at the commands of agents, to find those that change the main branch",
  },
  sharedState: { protects: true },

  themes: {
    night: {
      title: "Night",
      dark: true,
      // What isn't here comes from Sepulkit's own dark theme.
      colors: { background: "#10131a", surface: "#181c26", text: "#d8dee9", accent: "#88c0d0" },
      syntax: { keyword: "#81a1c1", string: "#a3be8c", comment: "#616e88" },
    },
  },

  hooks: {
    beforeCall({ tool, input }, { sharedState }) {
      if (!sharedState.protects || tool !== "shell") return;
      if (/\bgit\s+push\b.*\bmain\b/.test(input.command)) {
        return { ask: "This pushes to the main branch." };
      }
    },
  },

  commands: {
    protect: {
      title: "Ask before a push to main, or stop asking",
      key: "ctrl-shift-b",
      run(_, { sharedState }) {
        sharedState.protects = !sharedState.protects;
        return sharedState.protects ? "Sepulkit asks again." : "Sepulkit doesn't ask any more.";
      },
    },
  },

  tests: {
    async "asks before a push to main"({ hooks, command }) {
      const push = { tool: "shell", input: { command: "git push origin main" } };
      assert((await hooks.beforeCall(push))?.ask);
      assertEqual(await hooks.beforeCall({ tool: "shell", input: { command: "ls" } }), undefined);
      await command("protect");
      assertEqual(await hooks.beforeCall(push), undefined);
    },
  },
});
