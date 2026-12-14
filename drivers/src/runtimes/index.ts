import type { Runtime } from '../runtime.js';
import { claudeCode } from './claude-code/index.js';

export const runtimes: Runtime[] = [claudeCode];

export const runtimeOf = (type: string): Runtime | undefined => runtimes.find((runtime) => runtime.type === type);
