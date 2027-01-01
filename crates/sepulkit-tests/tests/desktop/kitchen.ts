import { assert, column, extension, sleep, text } from "sepulkit";

// Commands of all kinds.
export default extension({
  name: "kitchen",
  description: "Coffee for everybody.",
  sharedState: { cups: 0 },
  commands: {
    brew: {
      title: "Make coffee",
      key: "ctrl-shift-b",
      run(cups, { sharedState }) {
        sharedState.cups += Number(cups || 1);
        return `Now there are ${sharedState.cups} cups.`;
      },
    },
    spill: {
      title: "Spill everything",
      // Sepulkit has this one already.
      key: "ctrl-n",
      confirm: "Nobody can drink it then.",
      run(_, { sharedState }) {
        sharedState.cups = 0;
      },
    },
    burn: {
      title: "Burn the beans",
      run() {
        throw new Error("The pot is on fire.");
      },
    },
    roast: {
      title: "Roast the beans",
      run: () => sleep(50_000),
    },
    explain: {
      title: "Explain coffee",
      run: () => "Coffee is made of beans, which are seeds.\n\n".repeat(30),
    },
  },
  panels: {
    main: {
      title: "Kitchen",
      key: "ctrl-shift-y",
      view: ({ sharedState }) => column([text(`${sharedState.cups} cups`)]),
    },
  },
  tests: {
    async "makes coffee"({ command, panel }) {
      await command("brew", "2");
      assert(panel("main").text.includes("2 cups"));
    },
  },
});
