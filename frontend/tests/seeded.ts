/** A repeatable sequence of unsigned 32-bit integers for generated test cases. */
export function seeded(seed: number) {
  return () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed;
  };
}
