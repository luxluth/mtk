//! Fine-grained reactive state, derived computations, and scoped recomposition.
//!
//! Provides [`Signal`], [`Derived`], [`scope`], [`stateful`], [`batch`], and [`untracked`]
//! so subtrees can subscribe to individual reactive values and recompose surgically
//! without rebuilding the entire application view tree.
//!
//! # Two update paths
//!
//! The base model is unidirectional: an event emits a message, `update` mutates
//! the state, and the root view function runs again and is diffed against the
//! previous tree ([`View::rebuild`]). This module adds a second, narrower path:
//!
//! | | Root rebuild | Recomposition |
//! |---|---|---|
//! | Trigger | a message reached `update` | a [`Signal`] read by a scope changed |
//! | Runs again | the root view function | the builders of dirty scopes |
//! | Entry point | [`View::rebuild`] | [`View::recompose`] |
//! | Sees new plain (non-signal) state | yes | no, only what the builder captured |
//!
//! A message still rebuilds from the root by default, even if `update` only wrote
//! signals. Return [`Command::recompose_only`](crate::Command::recompose_only)
//! from `update` to skip it. A handler that writes a signal and emits no message
//! never reaches `update`, so it only recomposes.
//!
//! ```
//! use mtk::ui::widgets::text;
//! use mtk::ui::{Signal, View, scope};
//!
//! struct App {
//!     ticks: Signal<u32>,
//! }
//!
//! fn view(app: &App) -> impl View<App, Message = ()> + use<> {
//!     let ticks = app.ticks.clone(); // clones the handle, not the value
//!     scope(move || text(format!("{} ticks", ticks.get())))
//! }
//! ```
//!
//! # From a write to the screen
//!
//! 1. A write marks every subscribed scope as possibly stale, passing through
//!    any [`Derived`] in between, and flags the runtime of each scope's window.
//!    Nothing is computed yet.
//! 2. The runtime wakes that window's event loop, from any thread.
//! 3. The window walks its view tree with [`View::recompose`]. A marked scope
//!    compares what it read with what it saw, computing stale [`Derived`] values
//!    as needed. If something differs it runs its builder again and diffs the
//!    result against its previous view; otherwise it forwards the call to its
//!    content, as clean scopes do.
//!
//! The walk visits the whole mounted tree: what a scope saves is running the
//! builders and diffing outside it, not the traversal.
//!
//! # What is tracked
//!
//! A read subscribes the innermost builder *running on the current thread*: that
//! of a [`scope`], a [`stateful`] or a [`memoize`]. A builder only creates views.
//! They are built after it returns, so the closures of lazy views run outside the
//! builder that contains them. `memoize` tracks its own reads; those made by
//! [`adaptive`](crate::ui::adaptive()) and by the rows of a virtual list are not
//! tracked. Neither are reads in the root view function and in event handlers.
//!
//! Read the signal in the builder and pass the value in, or put a [`scope`]
//! inside the lazy closure.
//!
//! # Scope or memoize
//!
//! A [`scope`] runs again on every rebuild from above. A [`memoize`] is skipped
//! when its parameters are equal, and like a scope runs again when a signal it
//! read has changed. Pass it the plain values the view depends on, read signals
//! inside, and no revision counter or pointer comparison is needed in the key:
//!
//! ```
//! # use std::sync::Arc;
//! # use mtk::ui::{View, signal};
//! # use mtk::ui::memoize::memoize;
//! # use mtk::ui::widgets::text;
//! # fn check<V: View<(), Message = ()>>(_: V) {}
//! let songs = signal(Arc::new(vec!["Deceptacon"]));
//! let width = 320.0_f32;
//!
//! check(memoize(width, move |width| {
//!     let songs = songs.get();
//!     text(format!("{} songs in {width} px", songs.len()))
//! }));
//! ```
//!
//! [`memoize`]: crate::ui::memoize::memoize
//!
//! # Locking
//!
//! Closures given to [`Signal::with`], [`Signal::update`] and their variants run
//! while the signal's lock is held. Writing a signal inside its own `with`, or
//! touching it at all inside its own `update`, deadlocks or panics.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt;
use std::marker::PhantomData;
use std::panic::Location;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};

use crate::debugger::ScopeRun;
use crate::layout::Computed;
use crate::ui::event::EventResult;
use crate::ui::{Event, View};
use crate::{Context, Node};

static NEXT_SIGNAL_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_DERIVED_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_SCOPE_ID: AtomicU64 = AtomicU64::new(1);

/// Unique identifier for a [`Signal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SignalId(u64);

/// Unique identifier for a [`Derived`] computation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DerivedId(u64);

/// Unique identifier for a recomposition boundary: a [`Scope`], a [`Stateful`] or
/// a [`Memoize`](crate::ui::memoize::Memoize).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScopeId(u64);

impl ScopeId {
    pub(crate) fn next() -> Self {
        Self(NEXT_SCOPE_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// Per-window reactive runtime tracking dirty scopes and waking the event loop.
///
/// Each [`Context`] owns one, and each scope keeps the runtime it was built with,
/// so one signal can be read from several windows and wakes all of them.
pub(crate) struct ReactiveRuntime {
    /// Scopes marked dirty since the last [`take_has_dirty`](Self::take_has_dirty).
    /// Bookkeeping only: recomposition walks the tree and tests each scope's own
    /// flag, it does not look scopes up here.
    dirty_scopes: Mutex<HashSet<ScopeId>>,
    /// Whether a [`View::recompose`] walk is needed.
    has_dirty: AtomicBool,
    /// How many times a scope was recomposed in this window.
    evaluations: AtomicU64,
    /// Whether to fill `trace`, for the debugger.
    tracing: AtomicBool,
    trace: Mutex<Trace>,
    /// Requests a redraw and wakes the event loop. Unset while there is no surface.
    waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// What happened since the last [`ReactiveRuntime::take_trace`].
#[derive(Default)]
pub(crate) struct Trace {
    /// Where the signals that made a scope stale were written.
    pub writes: Vec<&'static Location<'static>>,
    /// What the scopes that ran again hold.
    pub scopes: Vec<ScopeRun>,
}

impl ReactiveRuntime {
    pub fn new() -> Self {
        Self {
            dirty_scopes: Mutex::new(HashSet::new()),
            has_dirty: AtomicBool::new(false),
            evaluations: AtomicU64::new(0),
            tracing: AtomicBool::new(false),
            trace: Mutex::default(),
            waker: Mutex::new(None),
        }
    }

    /// Records `id` as dirty and wakes the window, or leaves the wake-up to the
    /// end of the current [`batch`].
    ///
    /// `at` is where the signal was written.
    pub fn mark_dirty(runtime: &Arc<Self>, id: ScopeId, at: &'static Location<'static>) {
        if runtime.is_tracing() {
            let mut trace = lock(&runtime.trace);
            if !trace.writes.contains(&at) {
                trace.writes.push(at);
            }
        }
        if let Ok(mut dirty) = runtime.dirty_scopes.lock() {
            dirty.insert(id);
        }
        runtime.has_dirty.store(true, Ordering::Release);

        let batched = BATCH_DEPTH.with(|d| d.get() > 0);
        if batched {
            PENDING_BATCH_RUNTIMES.with(|pending| {
                let mut list = pending.borrow_mut();
                if !list.iter().any(|r| Arc::ptr_eq(r, runtime)) {
                    list.push(Arc::clone(runtime));
                }
            });
            return;
        }

        runtime.wake();
    }

    fn wake(&self) {
        let waker = self.waker.lock().ok().and_then(|g| g.clone());
        if let Some(wake) = waker {
            wake();
        }
    }

    #[cfg(test)]
    pub fn has_dirty(&self) -> bool {
        self.has_dirty.load(Ordering::Acquire)
    }

    /// Returns whether any scope became dirty since the last call, and resets it.
    ///
    /// The caller must follow `true` with a full [`View::recompose`] walk. A scope
    /// that walk does not reach keeps its own dirty flag set, and a scope already
    /// dirty does not notify again: it stays stale until it is rebuilt.
    pub fn take_has_dirty(&self) -> bool {
        let was_dirty = self.has_dirty.swap(false, Ordering::AcqRel);
        if was_dirty && let Ok(mut dirty) = self.dirty_scopes.lock() {
            dirty.clear();
        }
        was_dirty
    }

    /// Returns the number of scopes recomposed so far. A view that wraps others
    /// compares it around [`View::recompose`] to know whether anything below ran.
    pub fn evaluations(&self) -> u64 {
        self.evaluations.load(Ordering::Relaxed)
    }

    fn count_evaluation(&self) {
        self.evaluations.fetch_add(1, Ordering::Relaxed);
    }

    /// Starts or stops keeping a [`Trace`].
    pub fn set_tracing(&self, on: bool) {
        self.tracing.store(on, Ordering::Relaxed);
        self.take_trace();
    }

    fn is_tracing(&self) -> bool {
        self.tracing.load(Ordering::Relaxed)
    }

    pub fn take_trace(&self) -> Trace {
        std::mem::take(&mut *lock(&self.trace))
    }

    /// Forgets a scope that is being torn down.
    pub fn clear_scope(&self, id: ScopeId) {
        if let Ok(mut dirty) = self.dirty_scopes.lock() {
            dirty.remove(&id);
        }
    }

    /// Sets the function that wakes the window. It may be called from any thread.
    pub fn set_waker<F: Fn() + Send + Sync + 'static>(&self, f: F) {
        if let Ok(mut guard) = self.waker.lock() {
            *guard = Some(Arc::new(f));
        }
    }

    pub fn clear_waker(&self) {
        if let Ok(mut guard) = self.waker.lock() {
            *guard = None;
        }
    }
}

impl Default for ReactiveRuntime {
    fn default() -> Self {
        Self::new()
    }
}

/// Something an observer can read and depend on: a signal or a derived value.
trait Source: Send + Sync {
    /// Brings the value up to date and returns its version, which moves only
    /// when the value changes.
    fn refresh(&self) -> u64;

    fn subscribers(&self) -> &Subscribers;
}

/// The observers to notify when a [`Source`] may have changed.
#[derive(Default)]
struct Subscribers(Mutex<Vec<Weak<Subscription>>>);

impl Subscribers {
    fn add(&self, subscription: &Arc<Subscription>) {
        let mut list = lock(&self.0);
        // Dead entries are dropped only when the list is full, and room for as
        // many again is made then: the cost of a read stays constant on average.
        if list.len() == list.capacity() {
            list.retain(|s| s.strong_count() > 0);
            let live = list.len();
            list.reserve(live.max(4));
        }
        list.push(Arc::downgrade(subscription));
    }

    /// Marks every live subscriber stale, after releasing the list.
    fn notify(&self, at: &'static Location<'static>) {
        let mut live = Vec::new();
        lock(&self.0).retain(|s| {
            let subscription = s.upgrade();
            let alive = subscription.is_some();
            live.extend(subscription);
            alive
        });
        for subscription in live {
            subscription.mark_stale(at);
        }
    }
}

/// Nothing read has changed.
const CLEAN: u8 = 0;
/// Something read may have changed.
const STALE: u8 = 1;
/// The sources are being compared, or the observer is running again.
const CHECKING: u8 = 2;

/// Whom a [`Subscription`] tells that it went stale.
enum Target {
    Scope(ScopeId, Arc<ReactiveRuntime>),
    Derived(Arc<Subscribers>),
}

/// One run of a scope's builder or of a derived computation: what it read, and
/// whether that may have changed since.
///
/// Its owner holds it and sources refer to it weakly. Each run makes a new one,
/// and dropping the old one cancels all it had subscribed to.
pub(crate) struct Subscription {
    state: AtomicU8,
    /// What was read, in order, with the version seen by the first read. Holding
    /// the sources keeps alive a [`Derived`] created during the run.
    sources: Mutex<Vec<(Arc<dyn Source>, u64)>>,
    target: Target,
}

impl Subscription {
    fn new(target: Target) -> Arc<Self> {
        Arc::new(Self {
            state: AtomicU8::new(CLEAN),
            sources: Mutex::new(Vec::new()),
            target,
        })
    }

    fn is_clean(&self) -> bool {
        self.state.load(Ordering::Acquire) == CLEAN
    }

    /// Notes that a source may have changed, and passes it on without computing
    /// anything. A subscription already stale has passed it on before.
    fn mark_stale(&self, at: &'static Location<'static>) {
        if self.state.swap(STALE, Ordering::AcqRel) == STALE {
            return;
        }
        match &self.target {
            Target::Scope(id, runtime) => ReactiveRuntime::mark_dirty(runtime, *id, at),
            Target::Derived(subscribers) => subscribers.notify(at),
        }
    }

    /// Returns whether a source really changed, so that the owner must run again.
    ///
    /// Sources are refreshed in the order they were read, up to the first that
    /// changed: a later one may only have been read because of its old value.
    ///
    /// The subscription is clean only once all were compared. Until then, other
    /// readers of a derived value wait, and a new notification is passed on.
    pub(crate) fn changed(&self) -> bool {
        if self.is_clean() {
            return false;
        }
        self.state.swap(CHECKING, Ordering::AcqRel);
        let changed = lock(&self.sources)
            .iter()
            .any(|(source, seen)| source.refresh() != *seen);
        if !changed {
            // Fails if it was marked stale meanwhile, and leaves it so.
            let _ =
                self.state
                    .compare_exchange(CHECKING, CLEAN, Ordering::AcqRel, Ordering::Acquire);
        }
        changed
    }
}

/// Locks `mutex` even if a computation panicked while it was held: what these
/// mutexes guard is never left half written.
fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    /// The runs in progress on this thread, innermost last. `None` is [`untracked`].
    static OBSERVER_STACK: RefCell<Vec<Option<Arc<Subscription>>>> = const { RefCell::new(Vec::new()) };
    static BATCH_DEPTH: Cell<usize> = const { Cell::new(0) };
    static PENDING_BATCH_RUNTIMES: RefCell<Vec<Arc<ReactiveRuntime>>> = const { RefCell::new(Vec::new()) };
}

struct ObserverGuard;

impl Drop for ObserverGuard {
    fn drop(&mut self) {
        OBSERVER_STACK.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

fn push_observer(observer: Option<Arc<Subscription>>) -> ObserverGuard {
    OBSERVER_STACK.with(|stack| {
        stack.borrow_mut().push(observer);
    });
    ObserverGuard
}

struct BatchGuard;

impl Drop for BatchGuard {
    fn drop(&mut self) {
        let depth = BATCH_DEPTH.with(|d| {
            let next = d.get().saturating_sub(1);
            d.set(next);
            next
        });
        if depth == 0 {
            let runtimes =
                PENDING_BATCH_RUNTIMES.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
            for rt in runtimes {
                rt.wake();
            }
        }
    }
}

/// Coalesces reactive notifications within `f` so each affected window waker
/// runs at most once when the outermost `batch` returns.
///
/// Only the wake-up is deferred. Writes apply at once, and a [`Derived`] read
/// inside `f` sees them. Batches are per thread: writes made by other threads
/// meanwhile are not held back.
pub fn batch<R>(f: impl FnOnce() -> R) -> R {
    BATCH_DEPTH.with(|d| d.set(d.get() + 1));
    let _guard = BatchGuard;
    f()
}

/// Runs `f` without registering any [`Signal`] or [`Derived`] reads as
/// dependencies of the surrounding [`scope`] or [`derived`].
///
/// A [`Derived`] computed for the first time inside `f` still tracks its own
/// dependencies.
pub fn untracked<R>(f: impl FnOnce() -> R) -> R {
    let _guard = push_observer(None);
    f()
}

/// Makes `source` a dependency of the run in progress, if there is one.
///
/// The order matters when other threads write: subscribing first and noting the
/// version before the caller reads the value, a write in between can only cause
/// one run too many, never one too few.
fn track<S: Source + 'static>(source: &Arc<S>) {
    let observer = OBSERVER_STACK.with(|stack| stack.borrow().last().cloned());
    let Some(Some(observer)) = observer else {
        return;
    };
    let ptr = Arc::as_ptr(source).cast::<()>();
    if lock(&observer.sources)
        .iter()
        .any(|(known, _)| std::ptr::eq(Arc::as_ptr(known).cast::<()>(), ptr))
    {
        return;
    }
    source.subscribers().add(&observer);
    let version = source.refresh();
    let source: Arc<dyn Source> = Arc::<S>::clone(source);
    lock(&observer.sources).push((source, version));
}

struct SignalInner<T> {
    id: SignalId,
    value: RwLock<T>,
    version: AtomicU64,
    subscribers: Subscribers,
}

impl<T: Send + Sync> Source for SignalInner<T> {
    fn refresh(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    fn subscribers(&self) -> &Subscribers {
        &self.subscribers
    }
}

/// A thread-safe, cloneable reactive state cell that tracks reads inside
/// [`scope`] and [`derived`] computations.
///
/// Cloning shares the cell: every clone reads and writes the same value.
/// Equality is identity as well. Two signals are equal when they are clones of
/// one another, whatever they hold, so passing a signal as the key of
/// [`memoize`](crate::ui::memoize::memoize) never invalidates it. Pass its value.
///
/// See the [module documentation](self) for which reads are tracked and for
/// what must not be done while the value is borrowed.
///
/// # Examples
/// ```
/// use mtk::ui::signal;
///
/// let count = signal(1);
/// let same = count.clone();
/// same.set(2);
/// assert_eq!(count.get(), 2);
/// ```
pub struct Signal<T> {
    inner: Arc<SignalInner<T>>,
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T: Default + Send + Sync + 'static> Default for Signal<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: fmt::Debug> fmt::Debug for Signal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let val = self.inner.value.read().unwrap();
        f.debug_struct("Signal")
            .field("id", &self.inner.id)
            .field("version", &self.inner.version.load(Ordering::Relaxed))
            .field("value", &*val)
            .finish()
    }
}

impl<T> PartialEq for Signal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.inner.id == other.inner.id
    }
}

impl<T> Eq for Signal<T> {}

/// Creates a new [`Signal`] holding `value`.
pub fn signal<T: Send + Sync + 'static>(value: T) -> Signal<T> {
    Signal::new(value)
}

impl<T: Send + Sync + 'static> Signal<T> {
    /// Creates a new [`Signal`] holding `value`.
    pub fn new(value: T) -> Self {
        Self {
            inner: Arc::new(SignalInner {
                id: SignalId(NEXT_SIGNAL_ID.fetch_add(1, Ordering::Relaxed)),
                value: RwLock::new(value),
                version: AtomicU64::new(0),
                subscribers: Subscribers::default(),
            }),
        }
    }

    /// Returns this signal's unique identifier.
    pub fn id(&self) -> SignalId {
        self.inner.id
    }

    /// Returns the monotonic write version of this signal and tracks the read.
    pub fn version(&self) -> u64 {
        track(&self.inner);
        self.inner.version.load(Ordering::Acquire)
    }

    /// Clones and returns the current value, registering a dependency if
    /// called inside a [`scope`] or [`derived`].
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        track(&self.inner);
        self.inner.value.read().unwrap().clone()
    }

    /// Clones and returns the current value without registering any dependency.
    pub fn get_untracked(&self) -> T
    where
        T: Clone,
    {
        self.inner.value.read().unwrap().clone()
    }

    /// Borrows the current value for the duration of `f`, registering a
    /// dependency if called inside a [`scope`] or [`derived`].
    ///
    /// `f` runs under the read lock and must not write this signal.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        track(&self.inner);
        let guard = self.inner.value.read().unwrap();
        f(&guard)
    }

    /// Borrows the current value for the duration of `f` without tracking.
    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let guard = self.inner.value.read().unwrap();
        f(&guard)
    }

    /// Replaces the value if it compares unequal (`!=`), notifying subscribers.
    #[track_caller]
    pub fn set(&self, value: T)
    where
        T: PartialEq,
    {
        {
            let mut guard = self.inner.value.write().unwrap();
            if *guard == value {
                return;
            }
            *guard = value;
            self.inner.version.fetch_add(1, Ordering::Release);
        }
        self.inner.subscribers.notify(Location::caller());
    }

    /// Unconditionally replaces the value and notifies all subscribers.
    #[track_caller]
    pub fn set_unconditional(&self, value: T) {
        {
            let mut guard = self.inner.value.write().unwrap();
            *guard = value;
            self.inner.version.fetch_add(1, Ordering::Release);
        }
        self.inner.subscribers.notify(Location::caller());
    }

    /// Mutates the value in place and notifies all subscribers, even if `f`
    /// changed nothing. See [`update_if_changed`](Self::update_if_changed).
    ///
    /// `f` runs under the write lock and must not read or write this signal. If
    /// it panics the signal is poisoned, and every later access panics.
    #[track_caller]
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        {
            let mut guard = self.inner.value.write().unwrap();
            f(&mut guard);
            self.inner.version.fetch_add(1, Ordering::Release);
        }
        self.inner.subscribers.notify(Location::caller());
    }

    /// Mutates the value in place and notifies subscribers only if `f` returns `true`.
    #[track_caller]
    pub fn update_if_changed(&self, f: impl FnOnce(&mut T) -> bool) -> bool {
        let changed = {
            let mut guard = self.inner.value.write().unwrap();
            let changed = f(&mut guard);
            if changed {
                self.inner.version.fetch_add(1, Ordering::Release);
            }
            changed
        };
        if changed {
            self.inner.subscribers.notify(Location::caller());
        }
        changed
    }
}

struct DerivedInner<T> {
    id: DerivedId,
    compute: Box<dyn Fn() -> T + Send + Sync>,
    value: RwLock<Option<T>>,
    /// Moves each time `value` changes.
    version: AtomicU64,
    /// Held while checking or computing, so that others wait for the result.
    refreshing: Mutex<()>,
    /// The run that gave `value`; none before the first.
    run: Mutex<Option<Arc<Subscription>>>,
    subscribers: Arc<Subscribers>,
}

impl<T> DerivedInner<T> {
    fn run(&self) -> Option<Arc<Subscription>> {
        lock(&self.run).clone()
    }

    fn is_fresh(&self) -> bool {
        self.run().is_some_and(|run| run.is_clean())
    }
}

impl<T: PartialEq + Send + Sync> Source for DerivedInner<T> {
    /// Computes the value again if something it read has changed.
    ///
    /// The new run replaces the old one only once its value is stored. Until then
    /// the old run is not clean: another thread waits instead of reading the
    /// outdated value, and after a panic the next read computes again.
    fn refresh(&self) -> u64 {
        if !self.is_fresh() {
            let _refreshing = lock(&self.refreshing);
            if self.run().is_none_or(|run| run.changed()) {
                let run = Subscription::new(Target::Derived(Arc::clone(&self.subscribers)));
                let value = {
                    let _guard = push_observer(Some(Arc::clone(&run)));
                    (self.compute)()
                };
                let same = self.value.read().unwrap().as_ref() == Some(&value);
                if !same {
                    *self.value.write().unwrap() = Some(value);
                    self.version.fetch_add(1, Ordering::Release);
                }
                *lock(&self.run) = Some(run);
            }
        }
        self.version.load(Ordering::Acquire)
    }

    fn subscribers(&self) -> &Subscribers {
        &self.subscribers
    }
}

/// A lazily evaluated, memoized reactive computation backed by [`Signal`] or
/// other [`Derived`] values.
///
/// It computes on the first read, then again on the first read after a
/// dependency changed. Dependencies are collected anew on each run, so a branch
/// not taken is not a dependency.
///
/// What reads it runs again only if the result compares unequal (`!=`). A scope
/// reading `derived(move || n.get() > 100)` does not recompose while the answer
/// stays the same, however often `n` changes. This makes it the way to depend on
/// one part of a larger signal, such as a field of a struct.
///
/// Create it outside the [`scope`] that reads it and move a clone in. One created
/// by the builder works, but starts over each time the scope recomposes.
///
/// If the computation panics, so does the read, and the next read tries again.
///
/// The computation must not read its own `Derived`, directly or through others.
///
/// # Examples
/// ```
/// use mtk::ui::{derived, signal};
///
/// let price = signal(10);
/// let p = price.clone();
/// let with_tax = derived(move || p.get() * 120 / 100);
///
/// assert_eq!(with_tax.get(), 12);
/// price.set(100);
/// assert_eq!(with_tax.get(), 120);
/// ```
pub struct Derived<T> {
    inner: Arc<DerivedInner<T>>,
}

impl<T> Clone for Derived<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T> PartialEq for Derived<T> {
    fn eq(&self, other: &Self) -> bool {
        self.inner.id == other.inner.id
    }
}

impl<T> Eq for Derived<T> {}

impl<T: fmt::Debug> fmt::Debug for Derived<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let val = self.inner.value.read().unwrap();
        f.debug_struct("Derived")
            .field("id", &self.inner.id)
            .field("dirty", &!self.inner.is_fresh())
            .field("value", &*val)
            .finish()
    }
}

/// Creates a lazily evaluated [`Derived`] computation.
///
/// Call it where the result outlives the scopes that read it, see [`Derived`].
///
/// # Examples
/// ```
/// use mtk::ui::widgets::text;
/// use mtk::ui::{View, derived, scope, signal};
///
/// #[derive(Clone)]
/// struct Player {
///     playing: bool,
///     volume: f32,
/// }
///
/// let player = signal(Player { playing: true, volume: 0.5 });
/// let p = player.clone();
/// let playing = derived(move || p.with(|p| p.playing));
///
/// // Not affected by the volume.
/// let view = scope(move || text(if playing.get() { "pause" } else { "play" }));
/// # fn check<V: View<(), Message = ()>>(_: &V) {}
/// # check(&view);
/// player.update(|p| p.volume = 0.8);
/// ```
pub fn derived<T, F>(compute: F) -> Derived<T>
where
    T: PartialEq + Send + Sync + 'static,
    F: Fn() -> T + Send + Sync + 'static,
{
    Derived::new(compute)
}

impl<T: PartialEq + Send + Sync + 'static> Derived<T> {
    /// Creates a lazily evaluated [`Derived`] computation.
    pub fn new<F>(compute: F) -> Self
    where
        F: Fn() -> T + Send + Sync + 'static,
    {
        Self {
            inner: Arc::new(DerivedInner {
                id: DerivedId(NEXT_DERIVED_ID.fetch_add(1, Ordering::Relaxed)),
                compute: Box::new(compute),
                value: RwLock::new(None),
                version: AtomicU64::new(0),
                refreshing: Mutex::new(()),
                run: Mutex::new(None),
                subscribers: Arc::default(),
            }),
        }
    }

    /// Returns this derived computation's unique identifier.
    pub fn id(&self) -> DerivedId {
        self.inner.id
    }

    /// Clones and returns the computed value, recomputing only if dirty, and
    /// registers a dependency if called inside a [`scope`] or [`derived`].
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        track(&self.inner);
        self.inner.refresh();
        self.inner.value.read().unwrap().as_ref().unwrap().clone()
    }

    /// Clones and returns the computed value without tracking a dependency.
    pub fn get_untracked(&self) -> T
    where
        T: Clone,
    {
        self.inner.refresh();
        self.inner.value.read().unwrap().as_ref().unwrap().clone()
    }

    /// Borrows the computed value for the duration of `f`, registering a dependency.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        track(&self.inner);
        self.inner.refresh();
        let guard = self.inner.value.read().unwrap();
        f(guard.as_ref().unwrap())
    }

    /// Borrows the computed value for the duration of `f` without tracking.
    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.inner.refresh();
        let guard = self.inner.value.read().unwrap();
        f(guard.as_ref().unwrap())
    }
}

/// Runs `builder` with a new [`Subscription`] for the scope, or the memoized view,
/// as the observer.
///
/// Only `builder` is observed: the caller builds or diffs the returned view
/// afterwards. The caller must store the subscription, which keeps the subscriptions alive.
pub(crate) fn eval_scope<V>(
    scope_id: ScopeId,
    runtime: &Arc<ReactiveRuntime>,
    builder: impl FnOnce() -> V,
) -> (Arc<Subscription>, V) {
    let run = Subscription::new(Target::Scope(scope_id, Arc::clone(runtime)));
    let view = {
        let _guard = push_observer(Some(Arc::clone(&run)));
        builder()
    };
    (run, view)
}

/// Diffs `new_view` against the scope's previous view, in the scope's place.
///
/// That place is where the current root node is. A view without a node
/// (`None`, a hidden presence) goes to `parent`, before `next_sibling`.
pub(crate) fn recompose_in_place<State, V: View<State>>(
    new_view: V,
    prev_view: &mut V,
    inner_element: &mut V::Element,
    ctx: &mut Context,
    parent: Option<Node>,
    next_sibling: Option<Node>,
) {
    ctx.reactive.count_evaluation();
    let old_node = prev_view.get_node(inner_element);
    let (parent, next_sibling) = match old_node.parent(ctx) {
        Some(current) => (Some(current), old_node.next_sibling(ctx)),
        None => (parent, next_sibling),
    };
    if let Some(parent) = parent {
        new_view.rebuild_with_parent(prev_view, ctx, inner_element, parent, next_sibling);
    } else {
        crate::ui::rebuild_root(&new_view, prev_view, ctx, inner_element);
    }
    *prev_view = new_view;
    if ctx.reactive.is_tracing() {
        let node = prev_view.get_node(inner_element);
        let (name, source) = (ctx.debug_name(node), ctx.get_node_source(node));
        let scopes = &mut lock(&ctx.reactive.trace).scopes;
        match scopes
            .iter_mut()
            .find(|run| run.name == name && run.source == source)
        {
            Some(run) => run.count += 1,
            None => scopes.push(ScopeRun {
                name,
                source,
                count: 1,
            }),
        }
    }
}

/// A reactive view boundary that tracks [`Signal`] and [`Derived`] reads inside
/// `builder` and recomposes only its subtree when those dependencies change.
///
/// Created via [`scope`].
pub struct Scope<State, V, F> {
    builder: F,
    _marker: PhantomData<(State, V)>,
}

/// Creates a fine-grained reactive [`Scope`] around `builder`.
///
/// A scope is transparent: it adds no layout node, and emits its content's
/// messages. `builder` runs on mount, on each rebuild that reaches the scope
/// from above, and when a signal it read has changed. It is not a cache: use
/// [`memoize`](crate::ui::memoize::memoize) to skip rebuilds from above.
///
/// `builder` does not receive the application state. It captures what it needs
/// when the parent view is created, so clone signals into it; plain values it
/// captured stay as they were until the next rebuild from above.
///
/// `builder` must not write a signal it also reads: each run would schedule
/// another one.
///
/// # Examples
/// ```
/// use mtk::ui::widgets::{column, text};
/// use mtk::ui::{View, scope, signal};
///
/// let (hits, misses) = (signal(0), signal(0));
/// let (h, m) = (hits.clone(), misses.clone());
///
/// // Writing `hits` runs only the first builder again.
/// let view = column((
///     scope(move || text(format!("hits: {}", h.get()))),
///     scope(move || text(format!("misses: {}", m.get()))),
/// ));
/// # fn check<V: View<(), Message = ()>>(_: &V) {}
/// # check(&view);
/// ```
pub fn scope<State, V, F>(builder: F) -> Scope<State, V, F>
where
    F: Fn() -> V,
    V: View<State>,
{
    Scope {
        builder,
        _marker: PhantomData,
    }
}

/// Persistent element state maintained for a [`Scope`].
pub struct ScopeElement<V: View<State>, State> {
    scope_id: ScopeId,
    subscription: Arc<Subscription>,
    inner_view: V,
    inner_element: V::Element,
    _marker: PhantomData<State>,
}

impl<State, V, F> View<State> for Scope<State, V, F>
where
    F: Fn() -> V,
    V: View<State>,
{
    type Element = ScopeElement<V, State>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let scope_id = ScopeId::next();
        let (subscription, inner_view) = eval_scope(scope_id, &ctx.reactive, &self.builder);
        let inner_element = inner_view.build(ctx);
        ScopeElement {
            scope_id,
            subscription,
            inner_view,
            inner_element,
            _marker: PhantomData,
        }
    }

    fn rebuild(&self, _prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        let (subscription, new_view) = eval_scope(element.scope_id, &ctx.reactive, &self.builder);
        element.subscription = subscription;
        new_view.rebuild(&element.inner_view, ctx, &mut element.inner_element);
        element.inner_view = new_view;
    }

    fn rebuild_with_parent(
        &self,
        _prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        let (subscription, new_view) = eval_scope(element.scope_id, &ctx.reactive, &self.builder);
        element.subscription = subscription;
        new_view.rebuild_with_parent(
            &element.inner_view,
            ctx,
            &mut element.inner_element,
            parent,
            next_sibling,
        );
        element.inner_view = new_view;
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        ctx.reactive.clear_scope(element.scope_id);
        element.inner_view.teardown(ctx, &mut element.inner_element);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.inner_view.get_node(&element.inner_element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        element
            .inner_view
            .handle_event(&mut element.inner_element, state, event, ctx)
    }

    fn on_layout(&self, element: &mut Self::Element, computed: Computed, ctx: &mut Context) {
        element
            .inner_view
            .on_layout(&mut element.inner_element, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        if element.subscription.changed() {
            let (subscription, new_view) =
                eval_scope(element.scope_id, &ctx.reactive, &self.builder);
            element.subscription = subscription;
            recompose_in_place(
                new_view,
                &mut element.inner_view,
                &mut element.inner_element,
                ctx,
                parent,
                next_sibling,
            );
        } else {
            element
                .inner_view
                .recompose(&mut element.inner_element, ctx, parent, next_sibling);
        }
    }
}

/// A view with element-local reactive state (`Signal<T>`) preserved across
/// parent rebuilds.
///
/// Created via [`stateful`].
pub struct Stateful<T, State, V, Init, F> {
    init: Init,
    builder: F,
    _marker: PhantomData<(T, State, V)>,
}

/// Creates a view backed by local [`Signal<T>`] state initialized once on mount
/// and preserved across parent rebuilds.
///
/// This suits interface details the application does not care about, such as
/// whether a panel is expanded. `builder` behaves as in [`scope`], and receives
/// the signal to clone into its handlers. A handler that only writes the signal
/// returns `None`: no message is needed.
///
/// The state belongs to the position in the tree. It is dropped when the view is
/// unmounted, and in a plain `Vec` it stays at its index when the items are
/// reordered: use [`keyed`](crate::ui::keyed()) items for the state to follow
/// them. Later values of `init` are ignored while the view stays mounted.
///
/// # Examples
/// ```
/// use mtk::ui::widgets::text;
/// use mtk::ui::{View, ViewEventExt, stateful};
///
/// let view = stateful(
///     || 0,
///     |count| {
///         let clicks = count.clone();
///         text(format!("clicked {} times", count.get())).on_click(move |_, _| {
///             clicks.update(|n| *n += 1);
///             None
///         })
///     },
/// );
/// # fn check<V: View<(), Message = ()>>(_: &V) {}
/// # check(&view);
/// ```
pub fn stateful<T, State, V, Init, F>(init: Init, builder: F) -> Stateful<T, State, V, Init, F>
where
    T: Send + Sync + 'static,
    Init: Fn() -> T,
    F: Fn(&Signal<T>) -> V,
    V: View<State>,
{
    Stateful {
        init,
        builder,
        _marker: PhantomData,
    }
}

/// Persistent element state maintained for a [`Stateful`] view.
pub struct StatefulElement<T, V: View<State>, State> {
    signal: Signal<T>,
    scope_id: ScopeId,
    subscription: Arc<Subscription>,
    inner_view: V,
    inner_element: V::Element,
    _marker: PhantomData<State>,
}

impl<T, State, V, Init, F> View<State> for Stateful<T, State, V, Init, F>
where
    T: Send + Sync + 'static,
    Init: Fn() -> T,
    F: Fn(&Signal<T>) -> V,
    V: View<State>,
{
    type Element = StatefulElement<T, V, State>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let signal = Signal::new((self.init)());
        let scope_id = ScopeId::next();
        let (subscription, inner_view) =
            eval_scope(scope_id, &ctx.reactive, || (self.builder)(&signal));
        let inner_element = inner_view.build(ctx);
        StatefulElement {
            signal,
            scope_id,
            subscription,
            inner_view,
            inner_element,
            _marker: PhantomData,
        }
    }

    fn rebuild(&self, _prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        let (subscription, new_view) = eval_scope(element.scope_id, &ctx.reactive, || {
            (self.builder)(&element.signal)
        });
        element.subscription = subscription;
        new_view.rebuild(&element.inner_view, ctx, &mut element.inner_element);
        element.inner_view = new_view;
    }

    fn rebuild_with_parent(
        &self,
        _prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        let (subscription, new_view) = eval_scope(element.scope_id, &ctx.reactive, || {
            (self.builder)(&element.signal)
        });
        element.subscription = subscription;
        new_view.rebuild_with_parent(
            &element.inner_view,
            ctx,
            &mut element.inner_element,
            parent,
            next_sibling,
        );
        element.inner_view = new_view;
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        ctx.reactive.clear_scope(element.scope_id);
        element.inner_view.teardown(ctx, &mut element.inner_element);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.inner_view.get_node(&element.inner_element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        element
            .inner_view
            .handle_event(&mut element.inner_element, state, event, ctx)
    }

    fn on_layout(&self, element: &mut Self::Element, computed: Computed, ctx: &mut Context) {
        element
            .inner_view
            .on_layout(&mut element.inner_element, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        if element.subscription.changed() {
            let (subscription, new_view) = eval_scope(element.scope_id, &ctx.reactive, || {
                (self.builder)(&element.signal)
            });
            element.subscription = subscription;
            recompose_in_place(
                new_view,
                &mut element.inner_view,
                &mut element.inner_element,
                ctx,
                parent,
                next_sibling,
            );
        } else {
            element
                .inner_view
                .recompose(&mut element.inner_element, ctx, parent, next_sibling);
        }
    }
}

/// Ensures `BoxedView` type-checks with `Scope` and `Stateful` when erased.
#[allow(dead_code)]
fn _assert_any_element<T: Any>() {}

#[cfg(test)]
mod tests;
