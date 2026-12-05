// The Skills / Rules screens' ports: what the shared detail panes
// (components/skills/SkillDetail, components/rules/RuleDetail) and the group
// manager (components/GroupManagerModal) read and do.
//
// The desktop backs them with its Pinia stores and the file system
// (views/SkillsView, views/RulesView, components/skills/desktopSkillSource);
// the Remote Control web layout with the Host's library actions
// (src/controller/desktop/sources/library.ts).
//
// Types only (ESLint-enforced, see ./index.ts).
import type { Skill, SkillContent, SkillTarget } from '@/stores/skills'
import type { ApplyAllOutcome, Rule, RuleContent, RuleTarget } from '@/stores/rules'
import type { Group, GroupApplyOutcome, GroupColor } from '@/stores/groups'

/** A skill's extra file: its text, or the i18n key of why it is not shown. */
export type SkillFileRead = { text: string } | { issue: string }

/** SkillDetail's source. */
export interface SkillDetailSource {
  getSkill(id: string): Promise<SkillContent>
  createSkill(payload: { name: string; description: string; target: SkillTarget; content: string }): Promise<Skill>
  updateSkill(payload: { id: string; name: string; description: string; target: SkillTarget; content: string }): Promise<Skill>
  /** The skill's extra files (relative paths, SKILL.md left out). */
  listFiles(skill: Skill): Promise<string[]>
  readFile(skill: Skill, path: string): Promise<SkillFileRead>
  /** Show the skill's folder (Finder); null where there is none to show. */
  openFolder: ((id: string) => Promise<void>) | null
}

/** RuleDetail's source. */
export interface RuleDetailSource {
  getRule(id: string): Promise<RuleContent>
  createRule(payload: { name: string; description: string; target: RuleTarget; content: string }): Promise<Rule>
  updateRule(payload: { id: string; name: string; description: string; target: RuleTarget; content: string }): Promise<Rule>
  /** Show the rules folder (Finder); null where there is none to show. */
  openRulesFolder: (() => Promise<void>) | null
}

/** GroupManagerModal's source: one kind's groups (the desktop's groups store). */
export interface GroupsSource {
  readonly groups: Group[]
  fetchGroups(): Promise<void>
  createGroup(payload: { name: string; description: string; color: GroupColor | null }): Promise<Group>
  updateGroup(payload: { id: string; name: string; description: string; color: GroupColor | null }): Promise<Group>
  deleteGroup(groupId: string): Promise<void>
  /** Move a group to a new slot. */
  reorderGroups(from: number, to: number): Promise<void>
  getMembers(groupId: string): Promise<string[]>
  setMembers(groupId: string, itemIds: string[]): Promise<GroupApplyOutcome>
  applyGroupToAllProjects(groupId: string): Promise<ApplyAllOutcome>
}
