/**
 * The contract's own version, which an engine states (`GET /v1/engine`, `contract`) and an app checks before it uses
 * that engine, so neither assumes the two were built together.
 *
 * `generation` changes only when an app built for the last one would break: a real break, chosen on purpose. Within a
 * generation the API only grows, and `revision` counts each addition an app could come to rely on (a route, a field, a
 * message): raise it with the change that adds one. The document written from these declarations says both as its
 * version (`<generation>.<revision>`), and the engine reads them from the document it was built with.
 */
export type ContractVersion = { generation: number; revision: number };

export const contractVersion: ContractVersion = { generation: 1, revision: 2 };

/** How an engine fits an app: it `fits`, or the engine is too old or too new for what the app was built on. */
export type EngineFit = 'fits' | 'engine_too_old' | 'engine_too_new';

/**
 * Whether an engine that speaks `speaks` serves an app built on `needs` (this contract, unless the app names an older
 * revision that holds all it uses). An engine of an earlier generation, or of this one at an earlier revision, lacks
 * what the app may ask; so does one that states no contract at all, from before engines did. One of a later
 * generation dropped something the app may ask. A later revision only added.
 */
export function engineFit(speaks: ContractVersion | undefined, needs: ContractVersion = contractVersion): EngineFit {
  if (!speaks || speaks.generation < needs.generation) return 'engine_too_old';
  if (speaks.generation > needs.generation) return 'engine_too_new';
  return speaks.revision < needs.revision ? 'engine_too_old' : 'fits';
}

/** A contract's version as people read it: `1.4`. */
export const contractName = (version: ContractVersion) => `${version.generation}.${version.revision}`;
