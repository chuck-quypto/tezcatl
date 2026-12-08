import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { preferredModel, runnerInfo, runners, untestedRunner, type RunnerName, type RunnerStatus } from './runner'

type Check = { key: string; status?: RunnerStatus; problem?: { message: string; untested: boolean }; acceptError?: string }

// Checks the chosen CLI whenever the runner changes or `recheck` increases, offers the last model that
// worked with it, and lets the owner accept an untested version for the exact check they read.
export function RunnerChoice({ runner, onRunner, model, onModel, onReady, modelLabel, disabled, recheck = 0 }: {
  runner: RunnerName; onRunner: (runner: RunnerName) => void; model: string; onModel: (model: string) => void
  onReady: (ready: boolean) => void; modelLabel: string; disabled?: boolean; recheck?: number
}) {
  const key = `${runner}:${recheck}`
  const [check, setCheck] = useState<Check>({ key: '' })
  const [accepting, setAccepting] = useState(false)
  // A recheck or acceptance keeps a model the owner typed; only a runner change offers its remembered model.
  const offered = useRef<RunnerName | null>(null)
  const current: Check = check.key === key ? check : { key }
  const info = runnerInfo(runner)
  function ready(value: RunnerStatus) {
    setCheck({ key, status: value })
    if (offered.current !== runner) { offered.current = runner; onModel(preferredModel(runner, value.model)) }
    onReady(true)
  }
  useEffect(() => {
    let live = true
    invoke<RunnerStatus>(info.statusCommand)
      .then(value => { if (live) ready(value) })
      .catch(e => { if (live) { setCheck({ key, problem: { message: errorMessage(e), untested: untestedRunner(e) } }); onReady(false) } })
    return () => { live = false }
    // The parent's callbacks change every render; only a new runner or recheck asks the CLI again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key])
  async function accept() {
    if (!current.problem) return
    setAccepting(true)
    try { ready(await invoke<RunnerStatus>(info.acceptCommand, { seen: current.problem.message })) }
    catch (e) { setCheck({ ...current, acceptError: errorMessage(e) }) }
    finally { setAccepting(false) }
  }
  return <div className="runner-choice">
    <label>Runner<select disabled={disabled} value={runner} onChange={event => { onReady(false); onRunner(event.target.value as RunnerName) }}>{runners.map(option => <option key={option.name} value={option.name}>{option.label}</option>)}</select></label>
    <label>{modelLabel}<input disabled={disabled} value={model} onChange={event => { offered.current = runner; onModel(event.target.value) }} /></label>
    {current.status && <small>{current.status.version} · {info.auth}</small>}
    {current.status?.notices?.map((notice, i) => <p key={i} className="muted">{notice}</p>)}
    {current.problem && <p role="alert">{current.problem.message}</p>}
    {current.problem?.untested && <p><button disabled={accepting || disabled} onClick={() => void accept()}>Use this {info.label} version anyway</button>{current.acceptError && <span role="alert"> {current.acceptError}</span>}</p>}
  </div>
}
