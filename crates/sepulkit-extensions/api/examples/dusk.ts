import { extension } from "sepulkit";

export default extension({
  name: "dusk",
  description: "A dark theme with warm colours.",

  themes: {
    dusk: {
      title: "Dusk",
      dark: true,
      // What isn't here comes from Sepulkit's own dark theme.
      colors: {
        background: "#1a1620",
        surface: "#26202e",
        sidebar: "#15121a",
        text: "#e8e0ee",
        muted: "#a498b0",
        accent: "#e0a070",
        accentText: "#1a1620",
      },
      syntax: { keyword: "#d4a0e0", string: "#b8c890", comment: "#8d8298" },
    },
  },
});
