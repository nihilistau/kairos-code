import React from 'react'
import { useDesk, useTargetInfo } from './store.jsx'
import { ChatBody, PortraitBody, PlansBody, CodeBody, AgentsBody, GpuBody, SessionsBody, ActivityBody, GitBody, codeTarget } from './panels.jsx'

// Every kind of panel. Both views build from this list: the room hangs one of each on its walls, the
// standard view lays them out in columns (and can have several code windows).
export const TYPES = [
  { type: 'portrait', title: 'Shannon', glow: '#e8b64c', slot: 'back-l', about: 'Her portrait and mood' },
  { type: 'chat', title: 'Chat', glow: '#46d9e6', slot: 'back-c', about: 'Talk with Shannon' },
  { type: 'code', title: 'Kairos Code', glow: '#4ad98a', slot: 'left-b', many: true, about: 'A live thread: messages, tool calls, questions' },
  { type: 'plans', title: 'Plans', glow: '#9f8cff', slot: 'left-f', about: 'Milestones and live plans' },
  { type: 'mail', title: 'Agents', glow: '#f59e0b', slot: 'right-b', about: 'Teams, who is working, their mail' },
  { type: 'gpu', title: 'GPU', glow: '#e2685b', slot: 'right-f', about: 'Load, memory, temperature' },
  { type: 'sessions', title: 'Sessions', glow: '#5b9cf5', slot: 'back-r', about: 'Tasks, projects, sessions, teams' },
  { type: 'activity', title: 'Activity', glow: '#d977e6', slot: 'hidden', about: 'What is running and what happened' },
  { type: 'git', title: 'Git', glow: '#f1502f', slot: 'hidden', about: 'Branches, changes, commits, pull requests' },
]
export const TYPE = Object.fromEntries(TYPES.map((t) => [t.type, t]))

export function PanelBody({ type, panelKey }) {
  switch (type) {
    case 'portrait': return <PortraitBody />
    case 'chat': return <ChatBody />
    case 'code': return <CodeBody panelKey={panelKey} />
    case 'plans': return <PlansBody />
    case 'mail': return <AgentsBody />
    case 'gpu': return <GpuBody />
    case 'sessions': return <SessionsBody />
    case 'activity': return <ActivityBody />
    case 'git': return <GitBody />
    default: return null
  }
}

// A panel's title and the short status beside it: { title, status, tone } where tone colours the dot.
export function usePanelHead(type, panelKey) {
  const d = useDesk()
  const info = useTargetInfo(type === 'code' ? codeTarget(d, panelKey) : null)
  const k = d.kairos
  switch (type) {
    case 'portrait': return { title: k.person?.name || 'Shannon', status: k.person?.mood || '', tone: k.live ? 'live' : '' }
    case 'chat': return { title: `Chat${k.room ? ` · ${k.room.location.name}` : ''}`, status: k.busy ? 'speaking' : '', tone: k.busy ? 'live' : '' }
    case 'code': return { title: 'Kairos Code', status: d.tasks ? (d.tasks.online ? (info.live ? 'working' : 'serving') : 'offline') : '', tone: !d.tasks ? '' : !d.tasks.online ? 'bad' : info.live ? 'live' : 'ok' }
    case 'plans': return { title: 'Plans', status: d.plans ? `${d.plans.projects.length} projects` : '', tone: '' }
    case 'mail': return { title: 'Agents and mailboxes', status: d.liveTeams.length ? `${d.liveTeams.length} live` : d.mail ? `${d.mail.teams.length} teams` : '', tone: d.liveTeams.length ? 'live' : '' }
    case 'gpu': { const g = d.gpu?.gpus?.[0]; return { title: 'GPU', status: g ? `${Math.round(g.util)}%` : '', tone: g && g.util > 50 ? 'live' : '' } }
    case 'sessions': return { title: 'Sessions', status: d.liveSessions.length + d.running.length ? `${d.liveSessions.length + d.running.length} live` : '', tone: d.liveSessions.length + d.running.length ? 'live' : '' }
    case 'git': { const n = d.git?.projects?.reduce((a, p) => a + (p.repo?.changes?.length || 0), 0) || 0; return { title: 'Git', status: d.git ? (n ? `${n} changed` : 'clean') : '', tone: n ? 'live' : '' } }
    case 'activity': return { title: 'Activity', status: d.unread ? `${d.unread} new` : '', tone: d.waiting.length ? 'ask' : d.unread ? 'live' : '' }
    default: return { title: type, status: '', tone: '' }
  }
}
