/**
 * The engine's own client, in TypeScript with no framework, for Node 22 and later and for browsers: finding this
 * computer's engine (`discover`, Node only), its authenticated calls typed from the contract (`EngineClient`), and its
 * events followed across lost connections. The command line is built on it, and so is any app's own client.
 */
export { type DiscoverOptions, DiscoveryError, discover, engineFolder } from './discover.ts';
export { EngineClient, EngineError, type EngineOptions, type Socket, type SocketFactory } from './engine.ts';
export type { EngineEvents, EventHandlers, EventOptions } from './events.ts';
export { type Json, number, object, objects, record, string, strings } from './json.ts';
export type * from './types.ts';
