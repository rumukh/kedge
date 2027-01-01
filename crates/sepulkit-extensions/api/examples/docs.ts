import { extension, mcp } from "sepulkit";

// This server is behind an address and needs no key. One that's a program has `command`, `args` and `env`.
export default extension({
  name: "docs",
  description: "The documentation of Microsoft and Azure.",
  ...mcp({
    url: "https://learn.microsoft.com/api/mcp",
    why: "Searches the documentation. It gets to know what agents look for",
  }),
});
