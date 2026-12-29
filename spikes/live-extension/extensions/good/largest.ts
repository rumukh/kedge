import { button, column, list, panel, row } from "sepulkit";

/** Changed by the measurement, so that every version is new. */
const VERSION: number = 0;

/** The most expensive panel to draw that the host accepts. No text is the same as before. */
const buttons = (count: number, name: string) =>
  Array.from({ length: count }, (_, id) =>
    button({ id: String(id), label: `${name}.${id} v${VERSION}`, onClick: () => {} }),
  );
const rows = Array.from({ length: 3000 }, (_, id) => id);

export default panel({
  title: "Largest",
  state: {},
  view: () =>
    column([
      row(buttons(51, "top")),
      list({ id: "rows", items: rows, key: String, row: (id) => row(buttons(3, String(id))) }),
    ]),
});
