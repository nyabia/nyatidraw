import assert from 'node:assert/strict';
import { test } from 'node:test';

globalThis.location = new URL('http://localhost/');
globalThis.window = new EventTarget();
const { PenStroke } = await import('../src/browser.js');

function pen(timeStamp, clientX, pressure = 0.25) {
  return { timeStamp, clientX, clientY: 12.5, pressure, buttons: 1 };
}

function draw(packets) {
  const down = pen(0, 0);
  const stroke = new PenStroke(down);
  const line = [[0, stroke.pressure('begin', down)]];
  for (const packet of packets) {
    const moves = Array.isArray(packet) ? packet.slice(stroke.firstNewMove(packet))
      : stroke.acceptMove(packet) ? [packet] : [];
    for (const move of moves) line.push([move.clientX, stroke.pressure('move', move)]);
  }
  return line;
}

test('overlapping and fully replayed batches paint the same path as single deliveries', () => {
  const clean = [pen(4, 5), pen(8, 10), pen(12, 15), pen(16, 20), pen(20, 25)];
  const actual = draw([
    [pen(4, 5), pen(8, 10), pen(12, 15)],
    [pen(4, 5), pen(8, 10)],
    [pen(8, 10), pen(12, 15), pen(16, 20)],
    [pen(8, 10), pen(12, 15), pen(16, 20)],
    pen(20, 25),
  ]);
  assert.deepEqual(actual, draw(clean));
});

test('rounded timestamps preserve new motion, pressure-only changes and deliberate retracing', () => {
  assert.deepEqual(draw([
    [pen(4, 1), pen(4, 2), pen(4, 3)],
    [pen(4, 2), pen(4, 3), pen(4, 3, 0.1), pen(4, 4, 0)],
    [pen(5, 3), pen(5, 2)],
  ]), [[0, 0.25], [1, 0.25], [2, 0.25], [3, 0.25], [3, 0.1], [4, 0.1], [3, 0.25], [2, 0.25]]);
});

test('stale force cannot change the next contact when delivery switches between single and batched', () => {
  assert.deepEqual(draw([
    pen(8, 1, 0.03), [pen(4, 0, 1), pen(8, 1, 0.03), pen(12, 2, 0)],
    pen(8, 1, 1), pen(16, 3, 0),
  ]), [[0, 0.25], [1, 0.03], [2, 0.03], [3, 0.03]]);
});
