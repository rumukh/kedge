// Runs all tests, one after the other. `results.json` always says how far they are.
import { readFileSync, renameSync, statSync, writeFileSync } from "node:fs";
import { setTimeout as wait } from "node:timers/promises";
import tests from "./all.js";

/** How long each of them takes, in milliseconds. */
const TIME = 800;

/** Whether somebody else has started them. */
function areRunning() {
  try {
    const isNew = Date.now() - statSync("results.json").mtimeMs < 5 * TIME;
    const { tests } = JSON.parse(readFileSync("results.json", "utf8"));
    return isNew && tests.some(({ state }) => state === "waiting");
  } catch {
    return false;
  }
}

if (areRunning()) {
  console.log("The tests are already running. See results.json.");
  process.exit(1);
}

const results = {
  total: tests.length,
  passed: 0,
  failed: 0,
  tests: tests.map(({ name }) => ({ name, state: "waiting" })),
};

/** While somebody reads the file, it can't be replaced. Then the next test does it. */
function save() {
  writeFileSync("results.new", JSON.stringify(results, null, 2));
  try {
    renameSync("results.new", "results.json");
    return true;
  } catch {
    return false;
  }
}

save();
for (const [index, { name, run }] of tests.entries()) {
  await wait(TIME);
  try {
    run();
    results.passed++;
    results.tests[index].state = "passed";
    console.log(`✓ ${index + 1}/${tests.length} ${name}`);
  } catch (error) {
    results.failed++;
    results.tests[index].state = "failed";
    console.log(`✗ ${index + 1}/${tests.length} ${name}: ${error.message}`);
  }
  save();
}
while (!save()) await wait(20);
console.log(`\n${results.passed} of ${tests.length} tests passed.`);
process.exitCode = results.failed ? 1 : 0;