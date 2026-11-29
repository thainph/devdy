import type { InjectionKey, UnwrapNestedRefs } from 'vue'
import type { useFileViewer } from './useFileViewer'
export const viewerKey: InjectionKey<UnwrapNestedRefs<ReturnType<typeof useFileViewer>>> = Symbol('fileViewer')
