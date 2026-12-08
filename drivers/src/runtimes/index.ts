import type { Runtime } from '../runtime.js';
import { claudeCode } from './claude-code/index.js';

/** Every coding agent the drivers speak to: what the engine drives, in the order it lists them. */
export const runtimes: Runtime[] = [claudeCode];

export const runtimeOf = (type: string): Runtime | undefined => runtimes.find((runtime) => runtime.type === type);
