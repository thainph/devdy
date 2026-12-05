/** Badge tones a skill / rule group can be tinted with — a fixed set, so group chips stay on the
 * design system. Pure (no store) so the Remote Control web client can use it too. */
export const GROUP_COLORS = ['primary', 'info', 'success', 'warning', 'neutral'] as const
export type GroupColor = (typeof GROUP_COLORS)[number]
