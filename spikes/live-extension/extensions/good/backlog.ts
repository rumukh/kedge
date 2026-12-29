import { assert, button, column, input, list, panel, row, text, type Tone } from "sepulkit";

/** Changed by the measurement, so that every version is new. */
const VERSION: number = 0;
const TASKS: number = 40;

type Status = "open" | "running" | "done" | "failed";

interface Task {
  id: number;
  title: string;
  status: Status;
  minutes: number;
}

interface State {
  tasks: Task[];
  filter: string;
  selected: number | null;
}

const tones: Record<Status, Tone> = {
  open: "normal",
  running: "accent",
  done: "good",
  failed: "bad",
};

const next: Record<Status, Status> = {
  open: "running",
  running: "done",
  done: "open",
  failed: "open",
};

function sample(count: number): Task[] {
  const words = ["Import", "Rename", "Test", "Document", "Measure", "Simplify"];
  const statuses = Object.keys(tones) as Status[];
  return Array.from({ length: count }, (_, id) => ({
    id,
    title: `${words[id % words.length]} module ${id}`,
    status: statuses[id % statuses.length] ?? "open",
    minutes: (id * 7) % 50,
  }));
}

function matching(tasks: readonly Task[], filter: string): Task[] {
  const wanted = filter.trim().toLowerCase();
  return tasks.filter((task) => task.title.toLowerCase().includes(wanted));
}

function time(tasks: readonly Task[]): string {
  const minutes = tasks.reduce((sum, task) => sum + task.minutes, 0);
  return minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

export default panel<State>({
  title: "Backlog",
  state: { tasks: sample(TASKS), filter: "", selected: null },

  view({ state, set }) {
    const shown = matching(state.tasks, state.filter);
    const selected = state.tasks.find((task) => task.id === state.selected);
    const change = (id: number, status: Status) =>
      set({ tasks: state.tasks.map((task) => (task.id === id ? { ...task, status } : task)) });

    return column(
      [
        text(`Backlog, version ${VERSION}`, { style: "heading" }),
        text(`${shown.length} of ${state.tasks.length} tasks, ${time(shown)}`, { tone: "muted" }),
        input({
          id: "filter",
          label: "Filter tasks",
          placeholder: "Filter",
          value: state.filter,
          onChange: (filter) => set({ filter }),
        }),
        list({
          id: "tasks",
          items: shown,
          key: (task) => String(task.id),
          empty: "No task matches",
          onSelect: (task) => set({ selected: task.id }),
          row: (task) =>
            row([
              text(task.title, { tone: tones[task.status] }),
              text(`${task.minutes} min`, { tone: "muted" }),
              button({
                id: "next",
                label: next[task.status],
                onClick: () => change(task.id, next[task.status]),
              }),
            ]),
        }),
        selected && text(`Selected: ${selected.title}`, { style: "code" }),
      ],
      { gap: "medium" },
    );
  },

  tests: {
    "filters by title": (panel) => {
      panel.type("filter", "module 1");
      assert(panel.text.includes("module 1"));
      assert(!panel.text.includes("module 2"));
    },
    "moves a task on": (panel) => {
      assert(!panel.text.includes("Selected"));
      panel.click("tasks/0/next");
      panel.select("tasks", "0");
      assert(panel.text.includes("Selected: Import module 0"));
    },
  },
});
