import { useCallback, useEffect, useRef } from 'react';

/** Start a read whose result is valid only while it is the latest mounted read. */
export function useRequestEpoch() {
  const epoch = useRef(0);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      epoch.current++;
    };
  }, []);
  return useCallback(() => {
    const request = ++epoch.current;
    return () => mounted.current && epoch.current === request;
  }, []);
}
