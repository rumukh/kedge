import { extension } from "sepulkit";

function sizeOf(count: number): string {
  if (count > 2) return "large";
}

export default extension({
  name: "example",
  description: "An example.",
  tools: { size: { description: "Says how large it is.", run: () => sizeOf(3) } },
});
