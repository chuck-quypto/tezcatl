// A chat's latest kept summary as Today and the summary screen show it.
export type SessionSummary = { catalogId: string; resultId: string; title: string; summary: string; sections: { key: string; text: string }[]; state: string; runner: string; model: string; created: string; through: string }

export const summaryLabels: Record<string, string> = { did: 'What happened', state: 'Where it stands', next: 'Next step' }

// A chat active over a minute after the summary's last message has moved on since.
export const continuedSince = (summary: SessionSummary, lastActive: string) => Date.parse(lastActive) - Date.parse(summary.through) > 60_000
