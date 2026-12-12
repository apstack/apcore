/** Detect an `async` function across the native and transpiled forms. */
export function isAsyncHandler(handler: (...args: never[]) => unknown): boolean {
  const tag = Object.prototype.toString.call(handler);
  if (tag === '[object AsyncFunction]') return true;
  const ctorName = (handler as { constructor?: { name?: string } }).constructor?.name;
  return ctorName === 'AsyncFunction';
}
