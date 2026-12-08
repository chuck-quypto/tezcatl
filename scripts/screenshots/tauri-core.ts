// Stands in for the Tauri bridge so the real UI renders sample data in a browser.
import { answer } from './sample'

export async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  return answer(command, args) as T
}
export function convertFileSrc(path: string) { return path }
