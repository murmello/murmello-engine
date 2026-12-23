import { agentRouteSchemas, agentRoutes } from './agent-routes.ts';
import { computerRoutes } from './computer-routes.ts';
import { engineRoutes } from './engine-routes.ts';
import { profileRoutes } from './profile-routes.ts';
import { workspaceRoutes } from './workspace-routes.ts';

export * from './agent-routes.ts';
export * from './agents.ts';
export * from './command.ts';
export * from './computer-routes.ts';
export * from './conversation.ts';
export * from './engine-routes.ts';
export * from './profile-routes.ts';
export * from './route.ts';
export * from './version.ts';
export * from './workspace-routes.ts';

export const routes = [...engineRoutes, ...agentRoutes, ...profileRoutes, ...workspaceRoutes, ...computerRoutes];

export const routeSchemas = agentRouteSchemas;
