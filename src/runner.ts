import { useState } from 'react'
import type { NativeError } from './vault'

export type RunnerName = 'codex' | 'claude' | 'antigravity'
export type RunnerStatus = { version: string; model: string; notices?: string[] }

export const runners: { name: RunnerName; label: string; service: string; auth: string; statusCommand: string; acceptCommand: string; modelKey: string }[] = [
  // The Codex model key predates the runner choice; keeping it keeps the owner's remembered model.
  { name: 'codex', label: 'Codex', service: 'signed-in Codex service', auth: 'saved ChatGPT authentication', statusCommand: 'codex_status', acceptCommand: 'accept_codex_version', modelKey: 'tezcatl.generationModel' },
  { name: 'claude', label: 'Claude Code', service: 'signed-in Claude service', auth: 'Claude subscription sign-in', statusCommand: 'claude_status', acceptCommand: 'accept_claude_version', modelKey: 'tezcatl.generationModel.claude' },
  { name: 'antigravity', label: 'Antigravity', service: 'signed-in Antigravity service', auth: 'Google AI sign-in', statusCommand: 'antigravity_status', acceptCommand: 'accept_antigravity_version', modelKey: 'tezcatl.generationModel.antigravity' },
]
export const runnerInfo = (name: RunnerName) => runners.find(runner => runner.name === name) ?? runners[0]

const runnerKey = 'tezcatl.generationRunner'

// Only a version below the tested floor (or a few retired Codex features) is accepted this way; missing options never are.
export function untestedRunner(error: unknown): boolean {
  return (error as NativeError | null)?.kind === 'untested-runner'
}

export function preferredRunner(): RunnerName {
  try {
    const saved = localStorage.getItem(runnerKey)
    if (saved === 'claude' || saved === 'antigravity') return saved
    return 'codex'
  } catch { return 'codex' }
}

// The CLI's configured model can be unavailable to the signed-in account, so offer the last model that completed a run with this runner.
export function preferredModel(runner: RunnerName, configured: string): string {
  try { return localStorage.getItem(runnerInfo(runner).modelKey) || configured } catch { return configured }
}

function rememberRun(runner: RunnerName, model: string) {
  try { localStorage.setItem(runnerKey, runner); localStorage.setItem(runnerInfo(runner).modelKey, model.trim()) } catch { /* A preference only; generation already succeeded. */ }
}

// The runner, model and readiness a generation screen passes to RunnerChoice and its own run.
export function useRunnerChoice() {
  const [runner, setRunner] = useState(preferredRunner)
  const [model, setModel] = useState('')
  const [ready, setReady] = useState(false)
  const [recheck, setRecheck] = useState(0)
  return {
    runner, model, ready,
    // A new review waits for a fresh runner check before generation is offered.
    reset: () => setReady(false),
    // An untested version met at run time is shown, with its acceptance, by checking the runner again.
    untested: (error: unknown) => {
      if (!untestedRunner(error)) return false
      setReady(false); setRecheck(count => count + 1)
      return true
    },
    remember: () => rememberRun(runner, model),
    props: { runner, onRunner: setRunner, model, onModel: setModel, onReady: setReady, recheck },
  }
}
