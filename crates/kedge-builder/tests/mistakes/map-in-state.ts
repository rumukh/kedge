import { extension } from "kedge";

export default extension({
  name: "example",
  description: "An example.",
  sharedState: { seen: new Map<string, number>(), since: new Date() },
  commands: { nothing: { title: "Does nothing", run() {} } },
});
