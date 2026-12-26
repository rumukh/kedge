import { panel, text } from "kedge";

export default panel({
  title: "Broken",
  state: {},
  view({ state, set }) {
    document.title = "Hello";
    return text("Hello");
  },
});
