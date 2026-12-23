(() => {
  const host = globalThis.__host;
  delete globalThis.__host;
  const call = (op, args) => {
    const reply = JSON.parse(host(op, JSON.stringify(args ?? {})));
    if ('error' in reply) throw new Error(reply.error);
    return reply.value;
  };
  const query = (what, more) => ({
    ...(typeof what === 'object' && what !== null ? what : { name: what === undefined ? undefined : String(what) }),
    ...more,
  });
  class App {
    constructor(at, name, pid) {
      this.at = at;
      this.name = name;
      this.pid = pid;
    }
    #do(op, args) {
      return call(op, { ...args, at: this.at });
    }
    look(more) {
      return this.#do('look', typeof more === 'string' ? { find: more } : more);
    }
    read(find) {
      return this.#do('read', { find });
    }
    value(what, more) {
      return this.#do('value', query(what, more));
    }
    press(what, more) {
      for (const each of Array.isArray(what) ? what : [what]) this.#do('press', query(each, more));
      return this;
    }
    open(what, more) {
      this.#do('press', { ...query(what, more), twice: true });
      return this;
    }
    fill(what, text, more) {
      if (text === undefined)
        this.#do('fill_all', { fields: Object.entries(what).map(([name, value]) => ({ name, value })) });
      else if (typeof text === 'boolean') this.tick(what, text, more);
      else this.#do('fill', { ...query(what, more), text: String(text) });
      return this;
    }
    replace(old, text, what, more) {
      this.#do('replace', {
        ...(what === undefined ? {} : query(what, more)),
        text: String(old),
        option: String(text),
      });
      return this;
    }
    tick(what, on = true, more) {
      this.#do('tick', { ...query(what, more), on });
      return this;
    }
    choose(what, option, more) {
      this.#do('choose', { ...query(what, more), option: String(option) });
      return this;
    }
    type(text, into, more) {
      this.#do('type', { ...(into === undefined ? {} : query(into, more)), text: String(text) });
      return this;
    }
    key(...keys) {
      for (const each of keys.flat()) this.#do('key', { keys: String(each) });
      return this;
    }
    menu(...path) {
      this.#do('menu', { path: path.flat().map(String) });
      return this;
    }
    wait(what, more) {
      return this.#do('wait', query(what, more));
    }
    scroll(to = 1) {
      this.#do('scroll', typeof to === 'number' ? { pages: to } : query(to));
      return this;
    }
    click(x, y, count = 1) {
      this.#do('click', { x, y, count });
      return this;
    }
    picture() {
      return this.#do('picture');
    }
  }
  const made = ({ at, name, pid }) => new App(at, name, pid);
  globalThis.open = (what, more) =>
    made(call('open', typeof what === 'number' ? { pid: what, ...more } : { app: what, ...more }));
  globalThis.apps = () => call('apps');
  globalThis.sleep = (ms) => call('sleep', { ms });
  const log = (...values) =>
    call('log', { text: values.map((each) => (typeof each === 'string' ? each : JSON.stringify(each))).join(' ') });
  globalThis.console = { log, info: log, warn: log, error: log };
})();
