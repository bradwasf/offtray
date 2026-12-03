import './ai.css';
import { type AiSettings, DEFAULT_AI_ENDPOINT } from '@offtray/contracts';
import { Banner, Button, Spinner, Switch, TextField } from '@offtray/ui';
import { useEffect, useId, useState } from 'react';
import { isApiError } from '../../api/client';
import { offerReauth } from '../overlays/reauth';
import { aiErrorMessage, useAiModels, useAiSettingsQuery, useUpdateAiSettings } from './api';

function formatSize(bytes: number | null): string | null {
  if (bytes === null) return null;
  const gb = bytes / 1_000_000_000;
  return gb >= 1 ? `${gb.toFixed(1)} GB` : `${Math.round(bytes / 1_000_000)} MB`;
}

/** Settings → Local AI. */
export function AiSettingsSection() {
  const q = useAiSettingsQuery();
  const update = useUpdateAiSettings();
  const settings = q.data;
  const [endpoint, setEndpoint] = useState(settings?.endpoint ?? DEFAULT_AI_ENDPOINT);
  const [endpointError, setEndpointError] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);
  const models = useAiModels(testing && settings?.enabled === true);
  const selectId = useId();

  useEffect(() => {
    if (settings) setEndpoint(settings.endpoint);
  }, [settings?.endpoint]);

  const save = (patch: Partial<AiSettings>, after?: () => void) => {
    if (!settings) return;
    setEndpointError(null);
    update.mutate(
      { ...settings, ...patch },
      {
        onSuccess: after,
        onError: (e) => {
          const detail = isApiError(e, 'validation_failed')
            ? e.details.find((d) => d.path === 'endpoint')
            : undefined;
          if (detail) setEndpointError(`The address ${detail.message}.`);
          // Another address, or turning AI on, needs a recent sign-in.
          else offerReauth(e);
        },
      },
    );
  };

  if (q.isPending) {
    return (
      <section className="settings__section">
        <h2 className="settings__h2">Local AI</h2>
        <Spinner label="Loading" />
      </section>
    );
  }
  if (!settings) {
    return (
      <section className="settings__section">
        <h2 className="settings__h2">Local AI</h2>
        <Banner tone="danger">{aiErrorMessage(q.error)}</Banner>
      </section>
    );
  }

  const endpointDirty = endpoint.trim() !== settings.endpoint;
  const modelItems = models.data?.items ?? [];
  const testConnection = () => {
    if (testing) void models.refetch();
    else setTesting(true);
  };

  return (
    <section className="settings__section ai-settings">
      <h2 className="settings__h2">Local AI</h2>
      <p className="settings__lead">
        Optional summaries, action items, label suggestions and reply drafts from a model running on
        this computer through Ollama or a compatible server. Off unless you turn it on.
      </p>
      <ul className="ai-settings__facts">
        <li>
          When you click an AI button, the text of that conversation (at most its eight most recent
          messages, shortened) and, for label suggestions, the names of that account’s labels are
          sent to the address below. Nothing is sent otherwise.
        </li>
        <li>
          The address must be on this computer (127.0.0.1, [::1] or localhost). Offtray never uses a
          remote AI service and never downloads models.
        </li>
        <li>
          Suggestions are shown for you to review. The AI can’t send, move, delete or label mail;
          nothing happens unless you click.
        </li>
        <li>Results aren’t saved, and they aren’t written to logs.</li>
      </ul>

      <Switch
        label="Use local AI"
        description={
          settings.enabled && !settings.model
            ? 'Test the connection below, then choose a model.'
            : 'Shows AI buttons in the reader and composer.'
        }
        checked={settings.enabled}
        disabled={update.isPending}
        onCheckedChange={(enabled) => save({ enabled })}
      />

      <form
        className="ai-settings__endpoint"
        onSubmit={(e) => {
          e.preventDefault();
          save({ endpoint: endpoint.trim() }, () => setTesting(false));
        }}
      >
        <TextField
          label="Model server address"
          hint="Ollama listens on http://127.0.0.1:11434 by default."
          value={endpoint}
          spellCheck={false}
          autoComplete="off"
          inputMode="url"
          maxLength={100}
          error={endpointError ?? undefined}
          onChange={(e) => setEndpoint(e.target.value)}
        />
        <Button type="submit" size="sm" disabled={!endpointDirty || update.isPending}>
          Save address
        </Button>
      </form>

      <div className="ai-settings__test">
        <Button
          size="sm"
          variant="secondary"
          disabled={!settings.enabled || endpointDirty || models.isFetching}
          onClick={testConnection}
        >
          {models.isFetching ? <Spinner size={12} /> : null}
          Test connection
        </Button>
        <span className="ai-settings__status" role="status">
          {!settings.enabled
            ? 'Turn local AI on to test the connection.'
            : endpointDirty
              ? 'Save the address first.'
              : models.isError
                ? aiErrorMessage(models.error)
                : models.data
                  ? modelItems.length === 0
                    ? 'Connected, but no models are installed. Install one with Ollama first.'
                    : `Connected. ${modelItems.length} ${modelItems.length === 1 ? 'model' : 'models'} available.`
                  : null}
        </span>
      </div>

      <div className="ui-field ai-settings__model">
        <label className="ui-field__label" htmlFor={selectId}>
          Model
        </label>
        <select
          id={selectId}
          className="ui-input select"
          value={settings.model ?? ''}
          disabled={!settings.enabled || update.isPending || (!models.data && !settings.model)}
          onChange={(e) => save({ model: e.target.value === '' ? null : e.target.value })}
        >
          <option value="">{models.data ? 'Choose a model' : 'Test the connection first'}</option>
          {settings.model && !modelItems.some((m) => m.name === settings.model) ? (
            <option value={settings.model}>{settings.model}</option>
          ) : null}
          {modelItems.map((m) => {
            const extra = [m.parameterSize, formatSize(m.sizeBytes)].filter(Boolean).join(', ');
            return (
              <option key={m.name} value={m.name}>
                {extra ? `${m.name} (${extra})` : m.name}
              </option>
            );
          })}
        </select>
        {settings.model && models.data && !modelItems.some((m) => m.name === settings.model) ? (
          <span className="ui-field__error">This model isn’t installed on the server.</span>
        ) : null}
      </div>

      {update.isError && !endpointError ? (
        <Banner tone="danger">{aiErrorMessage(update.error)}</Banner>
      ) : null}
    </section>
  );
}
