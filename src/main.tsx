import { createRoot } from 'react-dom/client'
import { App } from './App'
import { copyLegacyPreferences } from './legacyPreferences'
import './style.css'

try { copyLegacyPreferences(localStorage) } catch { /* Preferences only; start without them. */ }
createRoot(document.getElementById('root')!).render(<App />)
