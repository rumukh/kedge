// All kinds of boards: with the mouse, with the keyboard, and only to look at.

import { type Cell, board, button, column, extension, row, text } from "sepulkit";

const PUZZLE = [
  "53..7....",
  "6..195...",
  ".98....6.",
  "8...6...3",
  "4..8.3..1",
  "7...2...6",
  ".6....28.",
  "...419..5",
  "....8..79",
];

const PIECES = ["♜♞♝♛♚♝♞♜", "♟♟♟♟♟♟♟♟", "", "", "", "", "♙♙♙♙♙♙♙♙", "♖♘♗♕♔♗♘♖"];

const COLOURS = ["accent", "good", "bad", "warning"] as const;

const place = (row: number, column: number) => `${row}/${column}`;

/** Everybody gets the same numbers, so a picture always looks the same. */
const chance = (seed: number) => ((seed * 7919 + 104729) % 1009) / 1009;

const isMine = (row: number, column: number) => chance(row * 30 + column) < 0.17;

function around(row: number, column: number): [number, number][] {
  const near: [number, number][] = [];
  for (let down = -1; down <= 1; down++) {
    for (let right = -1; right <= 1; right++) {
      const [y, x] = [row + down, column + right];
      if ((down || right) && y >= 0 && y < 16 && x >= 0 && x < 30) near.push([y, x]);
    }
  }
  return near;
}

export default extension({
  name: "boards",
  description: "Shows all kinds of boards.",
  themes: { night: { title: "Night", dark: true, colors: {} } },
  sessionState: {
    sudoku: {} as Record<string, number>,
    at: null as [number, number] | null,
    keys: [] as string[],
    from: null as [number, number] | null,
    moves: 0,
    mines: {} as Record<string, "open" | "flag">,
    small: {} as Record<string, string>,
  },

  panels: {
    sudoku: {
      title: "Sudoku",
      view: ({ sessionState: game }) =>
        column([
          board({
            id: "grid",
            label: "Sudoku",
            rows: 9,
            columns: 9,
            groups: [3, 3],
            cell(row, column) {
              const given = PUZZLE[row][column];
              const own = game.sudoku[place(row, column)];
              const isNear = game.at && (game.at[0] === row || game.at[1] === column);
              const fill = isNear ? "muted" : undefined;
              if (given !== ".") return { text: given, bold: true, fill };
              if (own) return { text: own, color: own === 1 ? "bad" : "accent", fill };
              const notes = [1, 2, 3, 4, 5, 6, 7, 8, 9].map((digit) =>
                chance(row * 81 + column * 9 + digit) < 0.6 ? digit : "",
              );
              return { notes, fill };
            },
            selected: game.at,
            onSelect(row, column) {
              game.at = [row, column];
            },
          }),
          row([
            button({ id: "clear", label: "Clear", onClick: () => void (game.sudoku = {}) }),
            text(`Keys: ${game.keys.join(" ")}`, { tone: "muted" }),
          ]),
        ]),
      onKey(key, { sessionState: game, cell, typed }) {
        game.keys.push(key === " " ? "Space" : typed === key ? key : `${key}=${typed}`);
        if (!cell || PUZZLE[cell.row][cell.column] !== ".") return;
        if (key >= "1" && key <= "9") game.sudoku[place(cell.row, cell.column)] = Number(key);
        if (key === "Backspace") delete game.sudoku[place(cell.row, cell.column)];
      },
    },

    chess: {
      title: "Chess",
      view: ({ sessionState: game }) =>
        column([
          board({
            id: "chess",
            label: "Chess",
            rows: 8,
            columns: 8,
            lines: "none",
            rowLabels: ["8", "7", "6", "5", "4", "3", "2", "1"],
            columnLabels: [..."abcdefgh"],
            cell: (row, column) => ({
              text: [...PIECES[row]][column],
              color: row < 2 ? "#101010" : "#ffffff",
              fill: (row + column) % 2 ? "#b58863" : "#d9b98f",
            }),
            selected: game.from,
            onSelect(row, column) {
              game.from = [row, column];
            },
            onClick() {
              game.moves += 1;
            },
          }),
          text(`${game.moves} clicks`),
        ]),
    },

    mines: {
      title: "Mines",
      view: ({ sessionState: game }) =>
        column([
          board({
            id: "field",
            label: "Mines",
            rows: 16,
            columns: 30,
            cell(row, column): Cell {
              const state = game.mines[place(row, column)];
              if (state === "flag") return { text: "🚩", fill: "muted", strength: 0.35 };
              if (state !== "open") return { fill: "muted", strength: 0.35 };
              if (isMine(row, column)) return { text: "✹", color: "bad" };
              const count = around(row, column).filter(([y, x]) => isMine(y, x)).length;
              return { text: count || "", color: COLOURS[(count - 1) % 4], bold: true };
            },
            onClick(row, column) {
              for (const [y, x] of [[row, column] as [number, number], ...around(row, column)]) {
                game.mines[place(y, x)] = "open";
              }
            },
            onRightClick(row, column) {
              game.mines[place(row, column)] = "flag";
            },
          }),
          text(`${Object.values(game.mines).filter((it) => it === "flag").length} flags`),
        ]),
    },

    month: {
      title: "January",
      view: () =>
        board({
          id: "month",
          label: "January 2027",
          rows: 6,
          columns: 7,
          height: 0.9,
          columnLabels: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
          cell(row, column) {
            const day = row * 7 + column - 3;
            if (day < 1 || day > 31) return { text: day < 1 ? day + 31 : day - 31, color: "muted" };
            if (day === 11) return { text: day, fill: "accent", strength: 1, bold: true };
            if (day % 6 === 2) return { text: day, fill: "good", title: `Meeting ${day}` };
            return day;
          },
        }),
    },

    week: {
      title: "Week",
      view: () =>
        board({
          id: "week",
          label: "Week",
          rows: 3,
          columns: 5,
          height: 1.1,
          rowLabels: ["8:00", "12:00", "16:00"],
          columnLabels: ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"],
          cell(row, column) {
            const words = ["Team lunch with everybody", "Tax", "Call mum\n17:30", "Donaudampfschiff"];
            const word = words[row * 5 + column - 3];
            return word ? { corner: `${row + 8}`, text: word, fill: COLOURS[column % 4] } : null;
          },
        }),
    },

    year: {
      title: "Year",
      view: () => {
        const months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        return column([
          text("Work in 2026", { style: "heading" }),
          board({
            id: "year",
            label: "Work in 2026",
            rows: 7,
            columns: 53,
            lines: "gaps",
            rowLabels: ["Mon", "", "Wed", "", "Fri", "", ""],
            columnLabels: Array.from({ length: 53 }, (_, week) =>
              week % 4.42 < 1 ? months[Math.floor(week / 4.42)] : "",
            ),
            cell(row, column) {
              const count = Math.floor(chance(column * 7 + row) * 12) - 3;
              const title = `${Math.max(count, 0)} hours`;
              return count > 0 ? { fill: "good", strength: count / 9, title } : { title };
            },
          }),
          board({
            id: "codes",
            label: "Codes",
            rows: 2,
            columns: 6,
            lines: "gaps",
            groups: [1, 3],
            cell: (row, column) => ({ text: row ? "2048" : 2 ** column, fill: "accent", strength: column / 5 }),
          }),
        ]);
      },
    },

    small: {
      title: "Small",
      view: ({ sessionState: game }) =>
        board({
          id: "small",
          label: "Tic-tac-toe",
          rows: 3,
          columns: 3,
          cell: (row, column) => game.small[place(row, column)],
          onClick(row, column) {
            const isFirst = Object.keys(game.small).length % 2 === 0;
            game.small[place(row, column)] ??= isFirst ? "✕" : "◯";
          },
        }),
    },
  },
});
