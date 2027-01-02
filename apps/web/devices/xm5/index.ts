import panelData from '@fujimod/emulator-ui/panels/xm5.json' with { type: 'json' };
import type { DevicePanel } from '@fujimod/emulator-ui/ui/layout';

/** X-M5's hand-arranged panel for the existing generic web control renderer. */
export const panel: DevicePanel = panelData as DevicePanel;
