import { panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: {},
  view({ state, set }) {
    document.title = "Hello";
    return text("Hello");
  },
});
