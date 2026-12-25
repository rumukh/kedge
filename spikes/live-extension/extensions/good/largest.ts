import { button, column, list, panel, row, text } from "kedge";

/** Changed by the measurement, so that every version is new. */
const VERSION: number = 0;

/** As much as the host accepts: nearly 500 parts to lay out on every frame, and 5000 rows. */
const lines = Array.from({ length: 485 }, (_, line) => `Line ${line} of version ${VERSION}`);
const rows = Array.from({ length: 5000 }, (_, id) => ({ id, title: `Row ${id}, version ${VERSION}` }));

export default panel({
  title: "Largest",
  state: {},
  view: () =>
    column([
      text(`Largest, version ${VERSION}`, { style: "heading" }),
      list({
        id: "rows",
        items: rows,
        key: (item) => String(item.id),
        row: (item) =>
          row([text(item.title), button({ id: "open", label: "Open", onClick: () => {} })]),
      }),
      column(
        lines.map((line) => text(line)),
        { gap: "none" },
      ),
    ]),
});