import { panel, text } from "sepulkit";

type Status = "idle" | "running" | "done";

function label(status: Status): string {
  switch (status) {
    case "idle":
      return "Idle";
    case "running":
      return "Running";
    default: {
      const unreachable: never = status;
      return unreachable;
    }
  }
}

export default panel({
  title: "Broken",
  state: { status: "idle" as Status },
  view({ state, set }) {
    return text(label(state.status));
  },
});
