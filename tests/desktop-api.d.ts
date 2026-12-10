import type { DesktopApi } from '../shared/types';

declare global {
  interface Window {
    entrotect?: Omit<DesktopApi, 'onEvent'>;
  }
}
