import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  commands: {
    title: {
      title: "Title",
      run() {
        document.title = localStorage.getItem("title") ?? "";
      },
    },
  },
});
