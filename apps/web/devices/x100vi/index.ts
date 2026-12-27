import panelData from '@fujimod/emulator-ui/panels/x100vi.json' with { type: 'json' };
import type { DevicePanel } from '@fujimod/emulator-ui/ui/layout';

/** X100VI's hand-arranged panel for the existing generic web control renderer. */
export const panel: DevicePanel = panelData as DevicePanel;
