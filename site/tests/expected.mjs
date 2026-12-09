// Exact counters for every sandbox attack preset at its default limits. The Node and
// browser checks both expect these numbers, so a change here is a change in VM accounting.
export const ATTACK_COUNTERS = {
  "infinite-loop": { main: { trap: "OutOfFuel", fuel: 50000, mem: 80 } },
  "memory-bomb": { main: { trap: "OutOfMemory", fuel: 24712, mem: 589936 } },
  "stack-overflow": { main: { trap: "CallDepthExceeded", fuel: 381, mem: 5088 } },
  "number-poisoning": {
    not_a_number: { trap: "FloatNotFinite", fuel: 7, mem: 80 },
    infinity: { trap: "FloatNotFinite", fuel: 7, mem: 80 },
    overflow: { trap: "IntegerOverflow", fuel: 7, mem: 80 },
  },
  "out-of-bounds": {
    read_past_end: { trap: "IndexOutOfBounds", fuel: 69, mem: 192 },
    read_before_start: { trap: "IndexOutOfBounds", fuel: 13, mem: 160 },
  },
};
