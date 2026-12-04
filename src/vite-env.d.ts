/// <reference types="vite/client" />

interface ImportMetaEnv {
  /** '1' only in `vite --mode fake` (Controller Playwright harness). */
  readonly VITE_CONTROLLER_FAKE: string
}

declare module "*.vue" {
  import type { DefineComponent } from "vue";
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type, @typescript-eslint/no-explicit-any
  const component: DefineComponent<{}, {}, any>;
  export default component;
}
