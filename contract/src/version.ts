export type ContractVersion = { generation: number; revision: number };

export const contractVersion: ContractVersion = { generation: 2, revision: 0 };

export type EngineFit = 'fits' | 'engine_too_old' | 'engine_too_new';

export function engineFit(speaks: ContractVersion | undefined, needs: ContractVersion = contractVersion): EngineFit {
  if (!speaks || speaks.generation < needs.generation) return 'engine_too_old';
  if (speaks.generation > needs.generation) return 'engine_too_new';
  return speaks.revision < needs.revision ? 'engine_too_old' : 'fits';
}

export const contractName = (version: ContractVersion) => `${version.generation}.${version.revision}`;
