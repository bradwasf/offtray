//! The supervisor lifecycle as a pure state machine. Timers and process
//! operations are effects; stale timers and exits of earlier processes are
//! recognised by their generation/token and ignored. Time is injected
//! (`now` is a monotonic offset), so every path is unit-tested with a fake
//! process.

use std::time::Duration;

use offtray_ipc::FatalCode;

use crate::origin::Origin;

/// Exponential backoff with a crash-loop cap. Crashes older than `window`
/// are forgotten, so a server that ran stably for a while gets a fresh budget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RestartPolicy {
    pub base_delay: Duration,
    pub multiplier: f64,
    pub max_delay: Duration,
    /// Automatic restarts allowed within `window` before giving up.
    pub max_restarts: usize,
    pub window: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            base_delay: Duration::from_millis(500),
            multiplier: 2.0,
            max_delay: Duration::from_secs(30),
            max_restarts: 5,
            window: Duration::from_secs(300),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartDecision {
    Restart { attempt: usize, after: Duration },
    GiveUp { crashes: usize },
}

impl RestartPolicy {
    /// `crash_times` includes the crash being decided.
    pub fn decide(&self, crash_times: &[Duration], now: Duration) -> RestartDecision {
        let recent = crash_times
            .iter()
            .filter(|t| now.saturating_sub(**t) <= self.window)
            .count();
        if recent > self.max_restarts {
            return RestartDecision::GiveUp { crashes: recent };
        }
        let attempt = recent.max(1);
        RestartDecision::Restart {
            attempt,
            after: self.delay(attempt),
        }
    }

    pub fn delay(&self, attempt: usize) -> Duration {
        let exponent = i32::try_from(attempt.saturating_sub(1)).unwrap_or(i32::MAX);
        let factor = self.multiplier.max(1.0).powi(exponent);
        let scaled = self.base_delay.as_secs_f64() * factor;
        if !scaled.is_finite() || scaled >= self.max_delay.as_secs_f64() {
            self.max_delay
        } else {
            Duration::from_secs_f64(scaled)
        }
    }
}

/// The validated content of a `ready` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerReady {
    pub port: u16,
    pub origin: Origin,
    /// Server-controlled; printable, at most 64 characters.
    pub server_version: String,
}

impl ServerReady {
    pub fn new(port: u16, origin: Origin, server_version: &str) -> Self {
        let clean: String = server_version
            .chars()
            .filter(|c| !c.is_control() && !crate::policy::external::is_format_char(*c))
            .take(64)
            .collect();
        Self {
            port,
            origin,
            server_version: clean,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessExit {
    Exited(i32),
    Signaled(i32),
}

impl std::fmt::Display for ProcessExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exited(c) => write!(f, "exit code {c}"),
            Self::Signaled(s) => write!(f, "signal {s}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Could not start at all (missing binary, Keychain, data directory).
    LaunchFailed(String),
    /// The server reported `fatal`. Not retried, except one retry on a free
    /// port after `port_unavailable`.
    Fatal(FatalCode, String),
    /// Too many crashes within the restart window.
    CrashLoop {
        crashes: usize,
        last_exit: Option<ProcessExit>,
        last_reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Idle,
    /// Launched (or launching); waiting for `ready`.
    Starting {
        attempt: usize,
    },
    Running(ServerReady),
    /// Graceful shutdown in progress (shutdown -> SIGTERM -> SIGKILL).
    Stopping,
    Stopped,
    /// Crashed; a new attempt is scheduled after `delay`.
    Restarting {
        attempt: usize,
        delay: Duration,
    },
    /// Gave up; needs a user action (Retry).
    Crashed(Failure),
}

impl State {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Starting { .. } | Self::Running(_) | Self::Stopping | Self::Restarting { .. }
        )
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting { .. } => "starting",
            Self::Running(_) => "running",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Restarting { .. } => "restarting",
            Self::Crashed(_) => "crashed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopStage {
    /// `shutdown` sent (or `fatal` received); waiting for the exit.
    AwaitingGracefulExit,
    /// stdin closed and SIGTERM sent.
    AwaitingTerm,
    /// SIGKILL sent.
    AwaitingKill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Term,
    Kill,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Start,
    Stop,
    Restart,
    Launched {
        generation: u64,
    },
    LaunchFailed {
        generation: u64,
        reason: String,
    },
    Ready {
        generation: u64,
        ready: ServerReady,
    },
    /// `ready` was well-formed but unacceptable (e.g. a non-loopback origin).
    ReadyInvalid {
        generation: u64,
        reason: String,
    },
    Fatal {
        generation: u64,
        code: FatalCode,
        message: String,
    },
    ReadyTimeout {
        generation: u64,
    },
    /// `/healthz` or the session exchange failed after `ready`.
    PostReadyFailed {
        generation: u64,
        reason: String,
    },
    Exited {
        generation: u64,
        exit: ProcessExit,
    },
    RestartTimerFired {
        token: u64,
    },
    StopTimerFired {
        generation: u64,
        stage: StopStage,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Prepare (fresh bootstrap secret, keys, port), spawn the process and
    /// write `init`. Reports `Launched` or `LaunchFailed`.
    Launch {
        generation: u64,
    },
    ScheduleReadyTimeout {
        generation: u64,
        after: Duration,
    },
    SendShutdown {
        generation: u64,
    },
    CloseStdin {
        generation: u64,
    },
    Signal {
        generation: u64,
        signal: Signal,
    },
    ScheduleStopTimer {
        generation: u64,
        stage: StopStage,
        after: Duration,
    },
    ScheduleRestart {
        token: u64,
        after: Duration,
    },
    /// Forget the persisted preferred port (after `port_unavailable`).
    ClearPreferredPort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timings {
    pub ready_timeout: Duration,
    pub shutdown_grace: Duration,
    pub term_grace: Duration,
    pub kill_grace: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            ready_timeout: Duration::from_secs(30),
            shutdown_grace: Duration::from_secs(5),
            term_grace: Duration::from_secs(3),
            kill_grace: Duration::from_secs(2),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Intent {
    None,
    Stop,
    Restart,
}

#[derive(Debug, Clone)]
pub struct Supervisor {
    state: State,
    generation: u64,
    process_alive: bool,
    crash_times: Vec<Duration>,
    policy: RestartPolicy,
    timings: Timings,
    intent: Intent,
    restart_token: u64,
    pending_fatal: Option<(FatalCode, String)>,
    last_crash_reason: Option<String>,
    port_retry_used: bool,
}

impl Supervisor {
    pub fn new(policy: RestartPolicy, timings: Timings) -> Self {
        Self {
            state: State::Idle,
            generation: 0,
            process_alive: false,
            crash_times: Vec::new(),
            policy,
            timings,
            intent: Intent::None,
            restart_token: 0,
            pending_fatal: None,
            last_crash_reason: None,
            port_retry_used: false,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn process_alive(&self) -> bool {
        self.process_alive
    }
    pub fn timings(&self) -> Timings {
        self.timings
    }

    #[allow(clippy::too_many_lines)]
    pub fn handle(&mut self, event: Event, now: Duration) -> Vec<Effect> {
        match event {
            Event::Start => match self.state {
                State::Idle | State::Stopped | State::Crashed(_) => {
                    self.reset_budget();
                    self.begin_launch(0)
                }
                State::Restarting { .. } => {
                    self.restart_token += 1;
                    self.begin_launch(0)
                }
                State::Stopping => {
                    self.intent = Intent::Restart;
                    vec![]
                }
                State::Starting { .. } | State::Running(_) => vec![],
            },

            Event::Stop => match self.state {
                State::Starting { .. } | State::Running(_) => {
                    self.intent = Intent::Stop;
                    self.state = State::Stopping;
                    vec![
                        Effect::SendShutdown {
                            generation: self.generation,
                        },
                        Effect::ScheduleStopTimer {
                            generation: self.generation,
                            stage: StopStage::AwaitingGracefulExit,
                            after: self.timings.shutdown_grace,
                        },
                    ]
                }
                State::Stopping => {
                    self.intent = Intent::Stop;
                    vec![]
                }
                State::Restarting { .. } => {
                    self.restart_token += 1;
                    self.state = State::Stopped;
                    vec![]
                }
                State::Idle | State::Stopped | State::Crashed(_) => {
                    self.state = State::Stopped;
                    vec![]
                }
            },

            Event::Restart => match self.state {
                State::Starting { .. } | State::Running(_) => {
                    self.intent = Intent::Restart;
                    self.state = State::Stopping;
                    vec![
                        Effect::SendShutdown {
                            generation: self.generation,
                        },
                        Effect::ScheduleStopTimer {
                            generation: self.generation,
                            stage: StopStage::AwaitingGracefulExit,
                            after: self.timings.shutdown_grace,
                        },
                    ]
                }
                State::Stopping => {
                    self.intent = Intent::Restart;
                    vec![]
                }
                State::Restarting { .. } => {
                    self.restart_token += 1;
                    self.reset_budget();
                    self.begin_launch(0)
                }
                State::Idle | State::Stopped | State::Crashed(_) => {
                    self.reset_budget();
                    self.begin_launch(0)
                }
            },

            Event::Launched { generation } => {
                if generation == self.generation {
                    self.process_alive = true;
                }
                vec![]
            }

            Event::LaunchFailed { generation, reason } => {
                if generation != self.generation {
                    return vec![];
                }
                self.process_alive = false;
                if self.intent == Intent::Stop && self.state == State::Stopping {
                    self.state = State::Stopped;
                } else {
                    self.state = State::Crashed(Failure::LaunchFailed(reason));
                }
                self.intent = Intent::None;
                vec![]
            }

            Event::Ready { generation, ready } => {
                if generation == self.generation && matches!(self.state, State::Starting { .. }) {
                    self.state = State::Running(ready);
                }
                vec![]
            }

            Event::ReadyInvalid { generation, reason } => {
                if generation == self.generation && matches!(self.state, State::Starting { .. }) {
                    self.terminate_for_restart(reason)
                } else {
                    vec![]
                }
            }

            Event::ReadyTimeout { generation } => {
                if generation == self.generation
                    && matches!(self.state, State::Starting { .. })
                    && self.process_alive
                {
                    self.terminate_for_restart("no ready message in time".into())
                } else {
                    vec![]
                }
            }

            Event::PostReadyFailed { generation, reason } => {
                if generation == self.generation && matches!(self.state, State::Running(_)) {
                    self.terminate_for_restart(reason)
                } else {
                    vec![]
                }
            }

            Event::Fatal {
                generation,
                code,
                message,
            } => {
                if generation != self.generation || !self.process_alive {
                    return vec![];
                }
                match self.state {
                    State::Starting { .. } | State::Running(_) => {
                        self.pending_fatal = Some((code, message));
                        vec![Effect::ScheduleStopTimer {
                            generation,
                            stage: StopStage::AwaitingGracefulExit,
                            after: self.timings.term_grace,
                        }]
                    }
                    _ => vec![],
                }
            }

            Event::Exited { generation, exit } => {
                if generation == self.generation {
                    self.handle_exit(exit, now)
                } else {
                    vec![]
                }
            }

            Event::RestartTimerFired { token } => match self.state {
                State::Restarting { attempt, .. } if token == self.restart_token => {
                    self.begin_launch(attempt)
                }
                _ => vec![],
            },

            Event::StopTimerFired { generation, stage } => {
                if generation != self.generation || !self.process_alive {
                    return vec![];
                }
                match stage {
                    StopStage::AwaitingGracefulExit => vec![
                        Effect::CloseStdin { generation },
                        Effect::Signal {
                            generation,
                            signal: Signal::Term,
                        },
                        Effect::ScheduleStopTimer {
                            generation,
                            stage: StopStage::AwaitingTerm,
                            after: self.timings.term_grace,
                        },
                    ],
                    StopStage::AwaitingTerm => vec![
                        Effect::Signal {
                            generation,
                            signal: Signal::Kill,
                        },
                        Effect::ScheduleStopTimer {
                            generation,
                            stage: StopStage::AwaitingKill,
                            after: self.timings.kill_grace,
                        },
                    ],
                    // SIGKILL cannot be ignored; if no exit was observed,
                    // treat the process as gone rather than wedging.
                    StopStage::AwaitingKill => self.handle_exit(ProcessExit::Signaled(9), now),
                }
            }
        }
    }

    fn reset_budget(&mut self) {
        self.crash_times.clear();
        self.port_retry_used = false;
    }

    fn begin_launch(&mut self, attempt: usize) -> Vec<Effect> {
        self.generation += 1;
        self.process_alive = false;
        self.pending_fatal = None;
        self.last_crash_reason = None;
        self.intent = Intent::None;
        self.state = State::Starting { attempt };
        vec![
            Effect::Launch {
                generation: self.generation,
            },
            Effect::ScheduleReadyTimeout {
                generation: self.generation,
                after: self.timings.ready_timeout,
            },
        ]
    }

    fn terminate_for_restart(&mut self, reason: String) -> Vec<Effect> {
        self.last_crash_reason = Some(reason);
        let generation = self.generation;
        vec![
            Effect::CloseStdin { generation },
            Effect::Signal {
                generation,
                signal: Signal::Term,
            },
            Effect::ScheduleStopTimer {
                generation,
                stage: StopStage::AwaitingTerm,
                after: self.timings.term_grace,
            },
        ]
    }

    fn handle_exit(&mut self, exit: ProcessExit, now: Duration) -> Vec<Effect> {
        self.process_alive = false;
        match self.state {
            State::Stopping => {
                if self.intent == Intent::Restart {
                    self.reset_budget();
                    return self.begin_launch(0);
                }
                self.intent = Intent::None;
                self.state = State::Stopped;
                vec![]
            }
            State::Starting { .. } | State::Running(_) => {
                if let Some((code, message)) = self.pending_fatal.take() {
                    if code == FatalCode::PortUnavailable && !self.port_retry_used {
                        self.port_retry_used = true;
                        let mut effects = vec![Effect::ClearPreferredPort];
                        effects.extend(self.begin_launch(1));
                        return effects;
                    }
                    self.state = State::Crashed(Failure::Fatal(code, message));
                    return vec![];
                }
                self.crash_times.push(now);
                match self.policy.decide(&self.crash_times, now) {
                    RestartDecision::Restart { attempt, after } => {
                        self.restart_token += 1;
                        self.state = State::Restarting {
                            attempt,
                            delay: after,
                        };
                        vec![Effect::ScheduleRestart {
                            token: self.restart_token,
                            after,
                        }]
                    }
                    RestartDecision::GiveUp { crashes } => {
                        self.state = State::Crashed(Failure::CrashLoop {
                            crashes,
                            last_exit: Some(exit),
                            last_reason: self.last_crash_reason.take(),
                        });
                        vec![]
                    }
                }
            }
            State::Idle | State::Stopped | State::Restarting { .. } | State::Crashed(_) => vec![],
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn secs(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    fn ready() -> ServerReady {
        ServerReady::new(
            4100,
            Origin::trusted_loopback("http://127.0.0.1:4100", 4100).unwrap(),
            "1.0",
        )
    }

    fn sup() -> Supervisor {
        Supervisor::new(RestartPolicy::default(), Timings::default())
    }

    /// Starts and brings generation `g` to running.
    fn run(s: &mut Supervisor, now: Duration) -> u64 {
        let effects = s.handle(Event::Start, now);
        let Some(Effect::Launch { generation }) = effects.first().cloned() else {
            panic!("{effects:?}")
        };
        s.handle(Event::Launched { generation }, now);
        s.handle(
            Event::Ready {
                generation,
                ready: ready(),
            },
            now,
        );
        assert!(matches!(s.state(), State::Running(_)));
        generation
    }

    #[test]
    fn backoff_and_crash_loop_cap() {
        let p = RestartPolicy::default();
        assert_eq!(p.delay(1), secs(0.5));
        assert_eq!(p.delay(2), secs(1.0));
        assert_eq!(p.delay(4), secs(4.0));
        assert_eq!(p.delay(7), secs(30.0));
        assert_eq!(p.delay(1000), secs(30.0));
        let crashes: Vec<Duration> = (0..5).map(|i| secs(f64::from(i))).collect();
        assert_eq!(
            p.decide(&crashes, secs(5.0)),
            RestartDecision::Restart {
                attempt: 5,
                after: secs(8.0)
            }
        );
        let six: Vec<Duration> = (0..6).map(|i| secs(f64::from(i))).collect();
        assert_eq!(
            p.decide(&six, secs(6.0)),
            RestartDecision::GiveUp { crashes: 6 }
        );
        // Old crashes fall out of the window.
        let old: Vec<Duration> = (0..6)
            .map(|i| secs(f64::from(i)))
            .chain([secs(1000.0)])
            .collect();
        assert_eq!(
            p.decide(&old, secs(1000.0)),
            RestartDecision::Restart {
                attempt: 1,
                after: secs(0.5)
            }
        );
    }

    #[test]
    fn start_ready_stop_graceful() {
        let mut s = sup();
        let g = run(&mut s, secs(0.0));
        let effects = s.handle(Event::Stop, secs(1.0));
        assert_eq!(
            effects,
            vec![
                Effect::SendShutdown { generation: g },
                Effect::ScheduleStopTimer {
                    generation: g,
                    stage: StopStage::AwaitingGracefulExit,
                    after: secs(5.0)
                }
            ]
        );
        assert_eq!(s.state(), &State::Stopping);
        assert_eq!(
            s.handle(
                Event::Exited {
                    generation: g,
                    exit: ProcessExit::Exited(0)
                },
                secs(1.1)
            ),
            vec![]
        );
        assert_eq!(s.state(), &State::Stopped);
        // A stale stop timer after exit is ignored.
        assert_eq!(
            s.handle(
                Event::StopTimerFired {
                    generation: g,
                    stage: StopStage::AwaitingGracefulExit
                },
                secs(6.0)
            ),
            vec![]
        );
    }

    #[test]
    fn stop_escalates_shutdown_term_kill() {
        let mut s = sup();
        let g = run(&mut s, secs(0.0));
        s.handle(Event::Stop, secs(1.0));
        assert_eq!(
            s.handle(
                Event::StopTimerFired {
                    generation: g,
                    stage: StopStage::AwaitingGracefulExit
                },
                secs(6.0)
            ),
            vec![
                Effect::CloseStdin { generation: g },
                Effect::Signal {
                    generation: g,
                    signal: Signal::Term
                },
                Effect::ScheduleStopTimer {
                    generation: g,
                    stage: StopStage::AwaitingTerm,
                    after: secs(3.0)
                }
            ]
        );
        assert_eq!(
            s.handle(
                Event::StopTimerFired {
                    generation: g,
                    stage: StopStage::AwaitingTerm
                },
                secs(9.0)
            ),
            vec![
                Effect::Signal {
                    generation: g,
                    signal: Signal::Kill
                },
                Effect::ScheduleStopTimer {
                    generation: g,
                    stage: StopStage::AwaitingKill,
                    after: secs(2.0)
                }
            ]
        );
        assert_eq!(
            s.handle(
                Event::StopTimerFired {
                    generation: g,
                    stage: StopStage::AwaitingKill
                },
                secs(11.0)
            ),
            vec![]
        );
        assert_eq!(s.state(), &State::Stopped);
    }

    #[test]
    fn crash_restarts_with_backoff_then_gives_up() {
        let mut s = sup();
        let mut now = 0.0;
        let mut g = run(&mut s, secs(now));
        let mut delays = vec![];
        loop {
            now += 1.0;
            let effects = s.handle(
                Event::Exited {
                    generation: g,
                    exit: ProcessExit::Exited(3),
                },
                secs(now),
            );
            match s.state().clone() {
                State::Restarting { delay, .. } => {
                    delays.push(delay);
                    let Some(Effect::ScheduleRestart { token, .. }) = effects.first().cloned()
                    else {
                        panic!()
                    };
                    let launch = s.handle(Event::RestartTimerFired { token }, secs(now));
                    let Some(Effect::Launch { generation }) = launch.first().cloned() else {
                        panic!()
                    };
                    g = generation;
                    s.handle(Event::Launched { generation: g }, secs(now));
                }
                State::Crashed(Failure::CrashLoop {
                    crashes, last_exit, ..
                }) => {
                    assert_eq!(crashes, 6);
                    assert_eq!(last_exit, Some(ProcessExit::Exited(3)));
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(
            delays,
            vec![secs(0.5), secs(1.0), secs(2.0), secs(4.0), secs(8.0)]
        );
        // Retry (Start) from the crashed state resets the budget.
        assert!(matches!(
            s.handle(Event::Start, secs(now)).first(),
            Some(Effect::Launch { .. })
        ));
    }

    #[test]
    fn stale_events_are_ignored() {
        let mut s = sup();
        let g1 = run(&mut s, secs(0.0));
        s.handle(
            Event::Exited {
                generation: g1,
                exit: ProcessExit::Signaled(11),
            },
            secs(1.0),
        );
        let State::Restarting { .. } = s.state() else {
            panic!()
        };
        // Exit/ready/fatal of the old generation change nothing.
        assert_eq!(
            s.handle(
                Event::Exited {
                    generation: g1,
                    exit: ProcessExit::Exited(0)
                },
                secs(1.1)
            ),
            vec![]
        );
        assert_eq!(
            s.handle(
                Event::Ready {
                    generation: g1,
                    ready: ready()
                },
                secs(1.1)
            ),
            vec![]
        );
        assert_eq!(
            s.handle(Event::RestartTimerFired { token: 999 }, secs(1.2)),
            vec![]
        );
        assert!(matches!(s.state(), State::Restarting { .. }));
        // Stop while waiting to restart cancels the restart.
        s.handle(Event::Stop, secs(1.3));
        assert_eq!(s.state(), &State::Stopped);
    }

    #[test]
    fn fatal_is_not_retried_except_port_once() {
        let mut s = sup();
        let effects = s.handle(Event::Start, secs(0.0));
        let Some(Effect::Launch { generation: g }) = effects.first().cloned() else {
            panic!()
        };
        s.handle(Event::Launched { generation: g }, secs(0.0));
        let e = s.handle(
            Event::Fatal {
                generation: g,
                code: FatalCode::PortUnavailable,
                message: "busy".into(),
            },
            secs(0.1),
        );
        assert!(matches!(e.as_slice(), [Effect::ScheduleStopTimer { .. }]));
        let e = s.handle(
            Event::Exited {
                generation: g,
                exit: ProcessExit::Exited(1),
            },
            secs(0.2),
        );
        assert_eq!(e.first(), Some(&Effect::ClearPreferredPort));
        let Some(Effect::Launch { generation: g2 }) = e.get(1).cloned() else {
            panic!("{e:?}")
        };
        s.handle(Event::Launched { generation: g2 }, secs(0.2));
        s.handle(
            Event::Fatal {
                generation: g2,
                code: FatalCode::PortUnavailable,
                message: "busy".into(),
            },
            secs(0.3),
        );
        s.handle(
            Event::Exited {
                generation: g2,
                exit: ProcessExit::Exited(1),
            },
            secs(0.4),
        );
        assert_eq!(
            s.state(),
            &State::Crashed(Failure::Fatal(FatalCode::PortUnavailable, "busy".into()))
        );

        let mut s = sup();
        let g = run(&mut s, secs(0.0));
        s.handle(
            Event::Fatal {
                generation: g,
                code: FatalCode::DatabaseKeyRejected,
                message: "key".into(),
            },
            secs(0.1),
        );
        s.handle(
            Event::Exited {
                generation: g,
                exit: ProcessExit::Exited(1),
            },
            secs(0.2),
        );
        assert_eq!(
            s.state(),
            &State::Crashed(Failure::Fatal(FatalCode::DatabaseKeyRejected, "key".into()))
        );
    }

    #[test]
    fn ready_timeout_invalid_ready_and_post_ready_failure_restart() {
        let mut s = sup();
        let e = s.handle(Event::Start, secs(0.0));
        assert_eq!(
            e.get(1),
            Some(&Effect::ScheduleReadyTimeout {
                generation: 1,
                after: secs(30.0)
            })
        );
        s.handle(Event::Launched { generation: 1 }, secs(0.0));
        let e = s.handle(Event::ReadyTimeout { generation: 1 }, secs(30.0));
        assert_eq!(e.first(), Some(&Effect::CloseStdin { generation: 1 }));
        s.handle(
            Event::Exited {
                generation: 1,
                exit: ProcessExit::Signaled(15),
            },
            secs(30.5),
        );
        assert!(matches!(s.state(), State::Restarting { attempt: 1, .. }));

        let mut s = sup();
        s.handle(Event::Start, secs(0.0));
        s.handle(Event::Launched { generation: 1 }, secs(0.0));
        let e = s.handle(
            Event::ReadyInvalid {
                generation: 1,
                reason: "origin".into(),
            },
            secs(0.1),
        );
        assert_eq!(
            e.get(1),
            Some(&Effect::Signal {
                generation: 1,
                signal: Signal::Term
            })
        );

        let mut s = sup();
        let g = run(&mut s, secs(0.0));
        let e = s.handle(
            Event::PostReadyFailed {
                generation: g,
                reason: "exchange".into(),
            },
            secs(0.1),
        );
        assert_eq!(e.first(), Some(&Effect::CloseStdin { generation: g }));
        // A ready timeout after running is ignored.
        assert_eq!(
            s.handle(Event::ReadyTimeout { generation: g }, secs(31.0)),
            vec![]
        );
    }

    #[test]
    fn restart_while_running_relaunches_after_exit() {
        let mut s = sup();
        let g = run(&mut s, secs(0.0));
        let e = s.handle(Event::Restart, secs(1.0));
        assert_eq!(e.first(), Some(&Effect::SendShutdown { generation: g }));
        let e = s.handle(
            Event::Exited {
                generation: g,
                exit: ProcessExit::Exited(0),
            },
            secs(1.5),
        );
        assert_eq!(e.first(), Some(&Effect::Launch { generation: g + 1 }));
        assert_eq!(s.state(), &State::Starting { attempt: 0 });
    }

    #[test]
    fn launch_failure_is_reported() {
        let mut s = sup();
        s.handle(Event::Start, secs(0.0));
        s.handle(
            Event::LaunchFailed {
                generation: 1,
                reason: "missing binary".into(),
            },
            secs(0.0),
        );
        assert_eq!(
            s.state(),
            &State::Crashed(Failure::LaunchFailed("missing binary".into()))
        );
    }

    #[test]
    fn display_version_is_sanitised() {
        let r = ServerReady::new(
            1,
            Origin::trusted_loopback("http://127.0.0.1:1", 1).unwrap(),
            &format!("1.0\u{202E}\n{}", "x".repeat(100)),
        );
        assert!(!r.server_version.contains('\n') && !r.server_version.contains('\u{202E}'));
        assert_eq!(r.server_version.chars().count(), 64);
    }
}
