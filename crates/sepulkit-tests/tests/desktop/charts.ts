import { column, drawing, extension, row, table, text } from "sepulkit";
import type { Node } from "sepulkit";

interface Cost {
  day: string;
  credits: number;
}

/** A bar for each day. */
function bars(costs: Cost[]): Node {
  const height = 110;
  const most = Math.max(...costs.map((cost) => cost.credits), 1);
  return drawing({
    width: costs.length * 64 + 8,
    height: height + 42,
    label: costs.map(({ day, credits }) => `${day}: ${credits}`).join(", "),
    shapes: costs.flatMap(({ day, credits }, index) => {
      const x = index * 64 + 8;
      const size = (credits / most) * height;
      return [
        {
          kind: "rectangle" as const,
          x,
          y: height + 18 - size,
          width: 48,
          height: size,
          radius: 3,
          fill: credits === most ? ("warning" as const) : ("accent" as const),
        },
        {
          kind: "text" as const,
          x: x + 24,
          y: height + 12 - size,
          text: `${credits}`,
          align: "center" as const,
        },
        {
          kind: "text" as const,
          x: x + 24,
          y: height + 36,
          text: day,
          align: "center" as const,
          fill: "muted" as const,
        },
      ];
    }),
  });
}

const week = [12, 30, 21, 44, 17, 0, 3];
const names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

export default extension({
  name: "charts",
  description: "Shows numbers as charts.",
  tools: {
    costs: {
      description: "Shows the user what the last days have cost.",
      parameters: { days: { type: "integer", minimum: 1, maximum: 7 } },
      readOnly: true,
      run({ days }) {
        const costs = week.slice(-days).map((credits, index) => ({
          day: names[7 - days + index] ?? "",
          credits,
        }));
        const sum = costs.reduce((sum, cost) => sum + cost.credits, 0);
        return {
          text: `The user sees a chart of the last ${days} days. In all, that's ${sum} credits.`,
          view: column(
            [
              row([text("What your agents have cost", { style: "heading" })]),
              bars(costs),
              table({
                id: "days",
                items: costs,
                key: (cost) => cost.day,
                columns: [
                  { title: "Day", cell: (cost) => cost.day },
                  { title: "Credits", cell: (cost) => cost.credits, align: "right" },
                ],
              }),
            ],
            { gap: "medium" },
          ),
        };
      },
    },
  },
  renderers: {
    csv(source) {
      const [head, ...lines] = source.trim().split("\n");
      const costs = lines.map((line) => {
        const [day = "", credits = ""] = line.split(",");
        return { day, credits: Number(credits) };
      });
      // Not everything in a table is a number.
      if (costs.length === 0 || costs.some((cost) => Number.isNaN(cost.credits))) return undefined;
      return column([text(`${head}`, { tone: "muted" }), bars(costs)]);
    },
  },
});
