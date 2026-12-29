import { dirname } from 'node:path';

import { readAdaptiveRuntimeSettings } from '../adaptive-runtime/settings.js';
import { readAdaptiveRuntimeState } from '../adaptive-runtime/state.js';
import { resolveSetupPaths } from '../setup/paths.js';
import { flaMenuEntries, menuLanguage, occupationNameMap } from './fla-menu.js';
import { menuCandidates } from './task-entry-named-fla.js';

// What a client's /fla menu lists now (fla-menu.js), read from the person's
// roster, nameable projects and occupation catalog: MCP prompts
// (src/mcp/fla-menu-prompts.js) and Codex prompt files
// (src/agents/codex/fla-prompts.js) both show this list.

// Whether the menu is on and its language (device settings, flaSlashMenu and
// consoleLanguage). Unreadable settings keep the default: on.
export function flaMenuSettings(application) {
  try { return application.flaMenuSettings?.() ?? { enabled: true, language: '' }; }
  catch { return { enabled: true, language: '' }; }
}

// Background checks have no lease. While the Provider is asleep, keep
// the last list (null); an explicitly disabled menu still clears it ([]).
function graphSleeping(runtimeConfigPath) {
  if (!runtimeConfigPath) return false;
  const paths = resolveSetupPaths({ dataDir: dirname(runtimeConfigPath) });
  const stage = readAdaptiveRuntimeState(paths.adaptiveRuntimeStatePath)?.stage;
  return ['provider-sleeping', 'sleeping', 'waking'].includes(stage) &&
    readAdaptiveRuntimeSettings(paths.adaptiveRuntimeSettingsPath).enabled;
}

export async function readFlaMenuEntries(application, sourceApplication, { background = false } = {}) {
  const { enabled, language } = flaMenuSettings(application);
  if (!enabled) return [];
  if (background && graphSleeping(application.runtimeConfigPath)) return null;
  const [candidates, catalog] = await Promise.all([menuCandidates(application),
    application.personal.occupationCatalog('list', { personal_space_id: application.config.personal.spaceId })
      .catch(() => null)]);
  return flaMenuEntries(candidates, { sourceApplication, language: menuLanguage(language),
    occupationNames: occupationNameMap(catalog) });
}
