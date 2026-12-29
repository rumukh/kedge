import { extension } from "sepulkit";

// Two themes, one of each kind.
export default extension({
  name: "colours",
  description: "Other colours for Sepulkit.",
  themes: {
    ink: {
      title: "Ink",
      dark: true,
      colors: {
        background: "#10131a", surface: "#181c26", sidebar: "#0c0f15", text: "#d8dee9",
        muted: "#8b94a7", border: "#262c3a", accent: "#88c0d0", good: "#a3be8c", bad: "#e06c75",
      },
      syntax: { keyword: "#81a1c1", string: "#a3be8c", comment: "#616e88" },
    },
    paper: {
      title: "Paper",
      dark: false,
      colors: { background: "#faf4e8", text: "#3b3226", accent: "#9a5b1e" },
    },
  },
});
