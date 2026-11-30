import { Component, type ErrorInfo, type ReactNode } from 'react';

interface Props {
  /** Short description of the region, used in the fallback text. */
  region: string;
  children: ReactNode;
  compact?: boolean;
  resetKey?: unknown;
}

interface State {
  failed: boolean;
}

/** Contains a rendering failure to one region; the rest of the app keeps working. Never logs mail content. */
export class ErrorBoundary extends Component<Props, State> {
  override state: State = { failed: false };

  static getDerivedStateFromError(): State {
    return { failed: true };
  }

  override componentDidUpdate(prev: Props): void {
    if (this.state.failed && prev.resetKey !== this.props.resetKey)
      this.setState({ failed: false });
  }

  override componentDidCatch(_error: Error, _info: ErrorInfo): void {
    // Intentionally silent: error details may contain message content.
  }

  override render(): ReactNode {
    if (!this.state.failed) return this.props.children;
    return (
      <div
        className={this.props.compact ? 'region-error region-error--compact' : 'region-error'}
        role="alert"
      >
        <p className="region-error__title">The {this.props.region} couldn’t be displayed.</p>
        <p className="region-error__body">
          Your mail is safe. Try again, or reload the window if it keeps happening.
        </p>
        <button
          type="button"
          className="ui-btn ui-btn--secondary ui-btn--sm"
          onClick={() => this.setState({ failed: false })}
        >
          Try again
        </button>
      </div>
    );
  }
}
