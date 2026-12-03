import { Button } from '@offtray/ui';
import { RefreshCw } from 'lucide-react';
import { useState } from 'react';
import { PRODUCT_NAME } from '../app/identity';
import { applyUpdate } from './register';
import { useUpdateAvailable } from './updates';

/**
 * "Update available · Reload". Never reloads by itself: an open message keeps
 * its text until the owner chooses (and the composer's unsaved-changes guard
 * still asks before a reload would lose any).
 */
export function UpdateBanner() {
  const available = useUpdateAvailable();
  const [busy, setBusy] = useState(false);
  if (!available) return null;
  return (
    <div className="update-banner" role="status" aria-live="polite">
      <RefreshCw aria-hidden="true" />
      <span>A new version of {PRODUCT_NAME} is available.</span>
      <Button
        size="sm"
        variant="primary"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          void applyUpdate().finally(() => setBusy(false));
        }}
      >
        Reload
      </Button>
    </div>
  );
}
