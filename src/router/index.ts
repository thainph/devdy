import { createRouter, createWebHistory, type RouteRecordRaw } from 'vue-router'
import SurfaceRouteView from '../views/SurfaceRouteView.vue'
import { SURFACE_PATHS, type SurfaceKind } from '../lib/surfaces'
import { IS_SESSION_WINDOW } from '../lib/windowMode'

// Every screen is its own chunk, loaded on first visit: the pop-out windows
// (permission prompt, file viewer, Slack…) share this entry and must not pay
// for chart.js, CodeMirror or the run screen. The router resolves a lazy
// component before it commits a navigation, so nothing half-renders, and
// KeepAlive still matches the loaded component's name.
const DashboardView = () => import('../views/DashboardView.vue')
const SkillsView = () => import('../views/SkillsView.vue')
const RulesView = () => import('../views/RulesView.vue')
const McpServersView = () => import('../views/McpServersView.vue')
const ServersView = () => import('../views/ServersView.vue')
const ProjectsView = () => import('../views/ProjectsView.vue')
const ProjectDetailView = () => import('../views/ProjectDetailView.vue')
const RunView = () => import('../views/RunView.vue')
const SettingsView = () => import('../views/SettingsView.vue')
const StatsView = () => import('../views/StatsView.vue')
const AboutView = () => import('../views/AboutView.vue')
const BackgroundProcessesView = () => import('../views/BackgroundProcessesView.vue')

// Skills / Rules / MCP / Servers edit in their list's detail pane now; the old
// editor URLs redirect there so stale links keep working.
function editorRedirects(base: string): RouteRecordRaw[] {
  return [
    { path: `${base}/new`, redirect: { path: base, query: { new: '1' } } },
    { path: `${base}/:id/edit`, redirect: (to) => ({ path: base, query: { id: String(to.params.id) } }) },
  ]
}

/**
 * Route of a surface tab. Surfaces always open as tabs; a pop-out session
 * window never hosts them: it hands them to the main window.
 */
function surfaceRoute(kind: SurfaceKind, name: string): RouteRecordRaw {
  return {
    path: SURFACE_PATHS[kind],
    name,
    component: SurfaceRouteView,
    props: { surface: kind },
    beforeEnter: async (to, from) => {
      const stay = from.matched.length > 0 ? false : '/dashboard'
      if (IS_SESSION_WINDOW) {
        const { openSurface } = await import('../lib/surfaceOpen')
        void openSurface(kind, to.query)
        return stay
      }
      return true
    },
  }
}

const router = createRouter({
  history: createWebHistory(),
  routes: [
    // The Runtime Dashboard is the start screen.
    { path: '/', redirect: '/dashboard' },
    { path: '/dashboard', name: 'dashboard', component: DashboardView },
    { path: '/skills', name: 'skills', component: SkillsView },
    ...editorRedirects('/skills'),
    { path: '/rules', name: 'rules', component: RulesView },
    ...editorRedirects('/rules'),
    { path: '/mcp', name: 'mcp', component: McpServersView },
    ...editorRedirects('/mcp'),
    { path: '/servers', name: 'servers', component: ServersView },
    ...editorRedirects('/servers'),
    { path: '/projects', name: 'projects', component: ProjectsView },
    // Surfaces: a tab of this window or their own OS window, per the
    // "Windows & tabs" setting (lib/surfaces). The guard diverts to the window.
    surfaceRoute('mentions', 'github-mentions'),
    surfaceRoute('prInbox', 'pr-inbox'),
    { path: '/gantt', redirect: '/radar' },
    surfaceRoute('radar', 'radar'),
    surfaceRoute('slack', 'slack'),
    surfaceRoute('todos', 'todos'),
    surfaceRoute('notes', 'notes'),
    surfaceRoute('file', 'file'),
    // The Focus board became the Todos list.
    { path: '/focus', redirect: '/todos' },
    { path: '/projects/:projectId', name: 'project-run', component: RunView },
    { path: '/projects/:projectId/run/:runId', name: 'project-run-detail', component: RunView },
    { path: '/projects/:projectId/settings', name: 'project-settings', component: ProjectDetailView },
    { path: '/stats', name: 'stats', component: StatsView },
    surfaceRoute('calendar', 'calendar'),
    { path: '/settings', name: 'settings', component: SettingsView },
    { path: '/processes', name: 'processes', component: BackgroundProcessesView },
    { path: '/about', name: 'about', component: AboutView },
    ...(import.meta.env.DEV
      ? [{
          path: '/dev/cyber-fox',
          name: 'dev-cyber-fox',
          component: () => import('../views/dev/CyberFoxDebugView.vue'),
        }]
      : []),
  ],
})

export default router
