import test from "node:test";
import assert from "node:assert/strict";
import { controls } from "../frontend/state.mjs";

test("acknowledgement and bridge are required to start", () => {
  assert.equal(controls("idle", false, false, false, true).start, false);
  assert.equal(controls("idle", true, false, false, false).start, false);
  assert.equal(controls("idle", true, false, false, true).start, true);
});
test("only ready sessions can submit and only once per task", () => {
  for (const phase of ["idle", "starting", "stopping", "faulted"]) {
    assert.equal(controls(phase, true, false, false, true).submit, false);
  }
  assert.equal(controls("ready", true, false, false, true).submit, true);
  assert.equal(controls("ready", true, true, false, true).submit, false);
});
test("stop is independent of an outstanding task", () => {
  assert.equal(controls("ready", true, true, false, true).stop, true);
  assert.equal(controls("starting", true, false, false, true).stop, true);
  assert.equal(controls("stopping", true, false, false, true).stop, false);
});
test("pending actions and lost bridge disable all operations", () => {
  assert.deepEqual(controls("ready", true, false, true, true), {
    start: false, stop: false, submit: false, acknowledge: false
  });
  assert.deepEqual(controls("ready", true, false, false, false), {
    start: false, stop: false, submit: false, acknowledge: false
  });
});
