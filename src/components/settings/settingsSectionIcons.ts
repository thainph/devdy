import {
  ArchiveRestore, Cloud, Database, CloudCog, CloudLightning, Cpu, FileText, Gauge, Globe, Github, Gitlab, HardDrive, Inbox, Layout,
  MessageSquare, Palette, Radio, Slack, Sparkles, Target, Terminal, UserCheck, UserCircle, type LucideIcon,
} from 'lucide-vue-next'
import type { SettingsSectionId } from '@/lib/settingsSections'

export const SETTINGS_SECTION_ICONS: Record<SettingsSectionId, LucideIcon> = {
  general: Palette,
  focus: Target,
  devices: Radio,
  backup: ArchiveRestore,
  storage: Database,
  layout: Layout,
  claude: UserCircle,
  codex: Terminal,
  ai: Sparkles,
  engine: Cpu,
  browser: Globe,
  prompts: FileText,
  usage: Gauge,
  github: Github,
  gitlab: Gitlab,
  aws: Cloud,
  azure: CloudCog,
  cloudflare: CloudLightning,
  slack: Slack,
  discord: MessageSquare,
  slackCustomers: UserCheck,
  google: HardDrive,
  inbox: Inbox,
}
