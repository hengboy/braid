/**
 * Binds every prototype method to the instance as an own property.
 *
 * Client instances cross the React boundary: a component may store
 * `client.http.listProjects` in a local, pass it to a `useEffect` dependency or
 * hand it to a child as a callback. A plain prototype method loses `this` in
 * that shape, and the failure only appears with the real client because the
 * workbench test doubles are plain functions. Binding at construction keeps a
 * detached reference working, and a method added later is covered without
 * touching this helper.
 */
export function bindInstanceMethods<T extends object>(instance: T): T {
  for (
    let prototype: object | null = Object.getPrototypeOf(instance);
    prototype !== null && prototype !== Object.prototype;
    prototype = Object.getPrototypeOf(prototype)
  ) {
    for (const name of Object.getOwnPropertyNames(prototype)) {
      if (name === "constructor") continue;
      const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
      if (typeof descriptor?.value !== "function") continue;
      Object.defineProperty(instance, name, {
        configurable: true,
        enumerable: false,
        value: descriptor.value.bind(instance),
        writable: true,
      });
    }
  }
  return instance;
}
