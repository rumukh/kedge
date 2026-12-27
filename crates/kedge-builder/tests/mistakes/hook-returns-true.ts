import { extension } from "kedge";

export default extension({
  name: "example",
  description: "An example.",
  needs: { conversation: "Looks for pushes" },
  hooks: {
    beforeCall: ({ tool }) => tool !== "shell",
  },
});
