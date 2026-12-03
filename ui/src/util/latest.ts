/**
 * Latest-wins guard for overlapping async loads: `next()` starts a request and returns a check that is true only while
 * no newer request started (and `cancel()` was not called) since. Responses whose check is false are dropped.
 */
export function latestGuard(): { next: () => () => boolean; cancel: () => void } {
  let current = 0;
  return {
    next: () => {
      const mine = ++current;
      return () => mine === current;
    },
    cancel: () => {
      current++;
    },
  };
}
