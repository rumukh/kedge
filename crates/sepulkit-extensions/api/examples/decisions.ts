import { assertEqual, assertThrows, extension } from "sepulkit";

interface Decision {
  id: number;
  what: string;
  why: string;
}

export default extension({
  name: "decisions",
  description: "Remembers what was decided in this project, and why.",
  // All later sessions of the project have them, too.
  projectState: { decisions: [] as Decision[], nextId: 1 },

  tools: {
    add: {
      description:
        "Keeps a decision for all later sessions of this project. Use it when the user has decided something that the code doesn't say.",
      parameters: {
        what: { type: "string", description: "The decision, in one sentence" },
        why: { type: "string", description: "The reason, if the user has said one", optional: true },
      },
      run({ what, why = "" }, { projectState }) {
        const decision = { id: projectState.nextId++, what, why };
        projectState.decisions.push(decision);
        return `Kept as number ${decision.id}.`;
      },
    },
    find: {
      description: "Returns the decisions of this project, or only those that have this text in them.",
      parameters: { text: { type: "string", optional: true } },
      readOnly: true,
      run({ text = "" }, { projectState }) {
        const lines = projectState.decisions.map(({ id, what, why }) => `${id}. ${what} ${why}`.trim());
        const found = lines.filter((line) => line.toLowerCase().includes(text.toLowerCase()));
        return found.join("\n") || "There are none.";
      },
    },
    forget: {
      description: "Removes a decision that doesn't count any more.",
      parameters: { id: { type: "integer" } },
      confirm({ id }, { projectState }) {
        const decision = projectState.decisions.find((decision) => decision.id === id);
        return decision && `Forget the decision "${decision.what}"?`;
      },
      run({ id }, { projectState }) {
        const at = projectState.decisions.findIndex((decision) => decision.id === id);
        if (at < 0) throw new Error(`There's no decision with the number ${id}. \`find\` returns all.`);
        projectState.decisions.splice(at, 1);
        return "It's gone.";
      },
    },
  },

  tests: {
    async "a decision can be found and forgotten"({ call }) {
      await call("add", { what: "Prices are whole cents.", why: "They don't add up otherwise." });
      assertEqual(await call("find", { text: "cents" }), "1. Prices are whole cents. They don't add up otherwise.");
      await call("forget", { id: 1 });
      assertEqual(await call("find", {}), "There are none.");
    },
    async "nobody can forget what isn't there"({ call }) {
      await assertThrows(() => call("forget", { id: 7 }), "no decision with the number 7");
    },
  },
});
