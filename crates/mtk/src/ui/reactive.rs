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
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};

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
    /// Requests a redraw and wakes the event loop. Unset while there is no surface.
    waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl ReactiveRuntime {
    pub fn new() -> Self {
        Self {
            dirty_scopes: Mutex::new(HashSet::new()),
            has_dirty: AtomicBool::new(false),
            evaluations: AtomicU64::new(0),
            waker: Mutex::new(None),
        }
    }

    /// Records `id` as dirty and wakes the window, or leaves the wake-up to the
    /// end of the current [`batch`].
    pub fn mark_dirty(runtime: &Arc<Self>, id: ScopeId) {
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
    fn notify(&self) {
        let mut live = Vec::new();
        lock(&self.0).retain(|s| {
            let subscription = s.upgrade();
            let alive = subscription.is_some();
            live.extend(subscription);
            alive
        });
        for subscription in live {
            subscription.mark_stale();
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
    fn mark_stale(&self) {
        if self.state.swap(STALE, Ordering::AcqRel) == STALE {
            return;
        }
        match &self.target {
            Target::Scope(id, runtime) => ReactiveRuntime::mark_dirty(runtime, *id),
            Target::Derived(subscribers) => subscribers.notify(),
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
        self.inner.subscribers.notify();
    }

    /// Unconditionally replaces the value and notifies all subscribers.
    pub fn set_unconditional(&self, value: T) {
        {
            let mut guard = self.inner.value.write().unwrap();
            *guard = value;
            self.inner.version.fetch_add(1, Ordering::Release);
        }
        self.inner.subscribers.notify();
    }

    /// Mutates the value in place and notifies all subscribers, even if `f`
    /// changed nothing. See [`update_if_changed`](Self::update_if_changed).
    ///
    /// `f` runs under the write lock and must not read or write this signal. If
    /// it panics the signal is poisoned, and every later access panics.
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        {
            let mut guard = self.inner.value.write().unwrap();
            f(&mut guard);
            self.inner.version.fetch_add(1, Ordering::Release);
        }
        self.inner.subscribers.notify();
    }

    /// Mutates the value in place and notifies subscribers only if `f` returns `true`.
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
            self.inner.subscribers.notify();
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
mod tests {
    use super::*;
    use crate::style::{Size, Style};
    use crate::ui::memoize::memoize;
    use crate::ui::widgets::{column, text, virtual_list_count};
    use crate::ui::{BoxedViewExt, Either, ViewEventExt};
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn test_signal_read_write_partial_eq_and_untracked() {
        let s = signal(10i32);
        let id = s.id();
        assert_eq!(s.get(), 10);
        assert_eq!(s.version(), 0);

        // Setting the same value is a no-op.
        s.set(10);
        assert_eq!(s.version(), 0);

        s.set(25);
        assert_eq!(s.get_untracked(), 25);
        assert_eq!(s.version(), 1);
        assert_eq!(s.id(), id);

        s.update(|v| *v += 5);
        assert_eq!(s.with_untracked(|v| *v), 30);
        assert_eq!(s.version(), 2);

        let changed = s.update_if_changed(|_| false);
        assert!(!changed);
        assert_eq!(s.version(), 2);

        let changed = s.update_if_changed(|v| {
            *v += 1;
            true
        });
        assert!(changed);
        assert_eq!(s.get(), 31);
        assert_eq!(s.version(), 3);
    }

    #[test]
    fn test_signal_cross_thread_wakeup() {
        let mut ctx = Context::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_clone = Arc::clone(&wakes);
        ctx.reactive.set_waker(move || {
            wakes_clone.fetch_add(1, Ordering::Relaxed);
        });

        let sig = signal(0i32);
        let sig_read = sig.clone();
        let view = scope::<(), _, _>(move || text::<_, ()>(sig_read.get().to_string()));
        let mut el = view.build(&mut ctx);
        assert_eq!(wakes.load(Ordering::Relaxed), 0);

        let handle = std::thread::spawn(move || {
            sig.set(42);
        });
        handle.join().unwrap();

        assert!(ctx.reactive.has_dirty());
        assert_eq!(wakes.load(Ordering::Relaxed), 1);

        assert!(ctx.reactive.take_has_dirty());
        view.recompose(&mut el, &mut ctx, None, None);
        assert_eq!(view.get_node(&el).get_text(&ctx), Some("42"));
    }

    #[test]
    fn test_derived_lazy_caching_chains_diamonds_and_branch_unsub() {
        let a = signal(2i32);
        let b = signal(3i32);
        let flag = signal(true);

        let d1_calls = Arc::new(AtomicUsize::new(0));
        let d1_calls_c = Arc::clone(&d1_calls);
        let a1 = a.clone();
        let d1 = derived(move || {
            d1_calls_c.fetch_add(1, Ordering::Relaxed);
            a1.get() * 10
        });

        let d2_calls = Arc::new(AtomicUsize::new(0));
        let d2_calls_c = Arc::clone(&d2_calls);
        let d1_c = d1.clone();
        let d2 = derived(move || {
            d2_calls_c.fetch_add(1, Ordering::Relaxed);
            d1_c.get() + 1
        });

        // Lazy: neither has run yet.
        assert_eq!(d1_calls.load(Ordering::Relaxed), 0);
        assert_eq!(d2_calls.load(Ordering::Relaxed), 0);

        assert_eq!(d2.get(), 21);
        assert_eq!(d1_calls.load(Ordering::Relaxed), 1);
        assert_eq!(d2_calls.load(Ordering::Relaxed), 1);

        // Cached on repeat read.
        assert_eq!(d2.get(), 21);
        assert_eq!(d1_calls.load(Ordering::Relaxed), 1);
        assert_eq!(d2_calls.load(Ordering::Relaxed), 1);

        // Diamond: `sum` depends on `d1` and `d2`, both derived from `a`.
        let sum_calls = Arc::new(AtomicUsize::new(0));
        let sum_calls_c = Arc::clone(&sum_calls);
        let d1_s = d1.clone();
        let d2_s = d2.clone();
        let sum = derived(move || {
            sum_calls_c.fetch_add(1, Ordering::Relaxed);
            d1_s.get() + d2_s.get()
        });
        assert_eq!(sum.get(), 41);
        assert_eq!(sum_calls.load(Ordering::Relaxed), 1);

        a.set(5);
        assert_eq!(sum.get(), 101);
        assert_eq!(d1_calls.load(Ordering::Relaxed), 2);
        assert_eq!(d2_calls.load(Ordering::Relaxed), 2);
        assert_eq!(sum_calls.load(Ordering::Relaxed), 2);

        // Dynamic branch unsubscription: when `flag` is false, `b` is no longer read.
        let branch_calls = Arc::new(AtomicUsize::new(0));
        let branch_calls_c = Arc::clone(&branch_calls);
        let flag_c = flag.clone();
        let b_c = b.clone();
        let branch = derived(move || {
            branch_calls_c.fetch_add(1, Ordering::Relaxed);
            if flag_c.get() { b_c.get() } else { 999 }
        });
        assert_eq!(branch.get(), 3);
        assert_eq!(branch_calls.load(Ordering::Relaxed), 1);

        flag.set(false);
        assert_eq!(branch.get(), 999);
        assert_eq!(branch_calls.load(Ordering::Relaxed), 2);

        // Mutating `b` while `flag` is false should NOT invalidate `branch`.
        b.set(100);
        assert_eq!(branch.get(), 999);
        assert_eq!(branch_calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn test_batch_coalesces_waker() {
        let mut ctx = Context::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_c = Arc::clone(&wakes);
        ctx.reactive.set_waker(move || {
            wakes_c.fetch_add(1, Ordering::Relaxed);
        });

        let a = signal(1);
        let b = signal(2);
        let ac = a.clone();
        let bc = b.clone();
        let view = scope::<(), _, _>(move || text::<_, ()>(format!("{}-{}", ac.get(), bc.get())));
        let _el = view.build(&mut ctx);

        batch(|| {
            a.set(10);
            b.set(20);
            batch(|| {
                a.set(11);
                b.set(21);
            });
            assert_eq!(wakes.load(Ordering::Relaxed), 0);
        });

        assert_eq!(wakes.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_scope_surgical_recomposition_only_rebuilds_dirty_sibling() {
        let mut ctx = Context::new();
        let sig_a = signal(1);
        let sig_b = signal(100);
        let builds_a = Arc::new(AtomicUsize::new(0));
        let builds_b = Arc::new(AtomicUsize::new(0));

        let sa = sig_a.clone();
        let ba = Arc::clone(&builds_a);
        let sb = sig_b.clone();
        let bb = Arc::clone(&builds_b);

        let view = column((
            scope::<(), _, _>(move || {
                ba.fetch_add(1, Ordering::Relaxed);
                text::<_, ()>(sa.get().to_string())
            }),
            scope::<(), _, _>(move || {
                bb.fetch_add(1, Ordering::Relaxed);
                text::<_, ()>(sb.get().to_string())
            }),
        ));

        let mut el = view.build(&mut ctx);
        ctx.root_attach(view.get_node(&el));
        assert_eq!(builds_a.load(Ordering::Relaxed), 1);
        assert_eq!(builds_b.load(Ordering::Relaxed), 1);

        sig_a.set(2);
        assert!(ctx.reactive.take_has_dirty());
        view.recompose(&mut el, &mut ctx, None, None);

        assert_eq!(builds_a.load(Ordering::Relaxed), 2);
        assert_eq!(builds_b.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_scope_root_node_swap_preserves_sibling_order() {
        let mut ctx = Context::new();
        let toggle = signal(true);
        let tc = toggle.clone();

        let view = column((
            text::<_, ()>("before"),
            scope::<(), _, _>(move || {
                if tc.get() {
                    Either::Left(text::<_, ()>("left"))
                } else {
                    Either::Right(column((text::<_, ()>("right"),)))
                }
            }),
            text::<_, ()>("after"),
        ));

        let mut el = view.build(&mut ctx);
        let root = view.get_node(&el);
        ctx.root_attach(root);

        assert_eq!(root.children(&ctx).len(), 3);
        let before_id = root.children(&ctx)[0];
        let after_id = root.children(&ctx)[2];

        toggle.set(false);
        assert!(ctx.reactive.take_has_dirty());
        view.recompose(&mut el, &mut ctx, None, None);

        let children = root.children(&ctx);
        assert_eq!(children.len(), 3);
        assert_eq!(children[0], before_id);
        assert_eq!(children[2], after_id);
    }

    #[test]
    fn test_scope_inside_memoize_boxed_and_virtual_list() {
        let mut ctx = Context::new();
        let item_sig = signal(7i32);
        let is_c = item_sig.clone();

        let vl = virtual_list_count(3, 20.0, move |i| {
            let s = is_c.clone();
            memoize(i, move |&idx| {
                let s2 = s.clone();
                scope::<(), _, _>(move || text::<_, ()>(format!("{}:{}", idx, s2.get()))).boxed()
            })
        })
        .style(Style::new().width(Size::px(200.0)).height(Size::px(100.0)));

        let mut el = vl.build(&mut ctx);
        let root = vl.get_node(&el);
        ctx.root_attach(root);
        ctx.compute_layout(200.0, 100.0);
        let comp = root.get_computed(&ctx).unwrap();
        vl.on_layout(&mut el, comp, &mut ctx);

        item_sig.set(99);
        assert!(ctx.reactive.take_has_dirty());
        vl.recompose(&mut el, &mut ctx, None, None);

        let content_node = root.children(&ctx)[0];
        let texts: Vec<String> = content_node
            .children(&ctx)
            .into_iter()
            .filter_map(|n| n.get_text(&ctx).map(str::to_owned))
            .collect();
        assert_eq!(texts, vec!["0:99", "1:99", "2:99"]);
    }

    #[test]
    fn test_stateful_preserves_local_state_across_parent_rebuild() {
        let mut ctx = Context::new();
        let make_view = |label: &'static str| {
            stateful::<i32, (), _, _, _>(
                || 0,
                move |count| {
                    let c_read = count.clone();
                    let c_write = count.clone();
                    text::<_, ()>(format!("{label}:{}", c_read.get())).on_click(move |_, _| {
                        c_write.update(|v| *v += 1);
                        None
                    })
                },
            )
        };

        let v1 = make_view("A");
        let mut el = v1.build(&mut ctx);
        let node = v1.get_node(&el);
        ctx.root_attach(node);
        assert_eq!(node.get_text(&ctx), Some("A:0"));

        let _ = v1.handle_event(
            &mut el,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                x: 0.0,
                y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );
        let (_res, msg) = v1.handle_event(
            &mut el,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                x: 0.0,
                y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );
        assert!(msg.is_none());
        assert!(ctx.reactive.take_has_dirty());
        v1.recompose(&mut el, &mut ctx, None, None);
        assert_eq!(v1.get_node(&el).get_text(&ctx), Some("A:1"));

        // Parent rebuild keeps the local Signal's count (1).
        let v2 = make_view("B");
        v2.rebuild(&v1, &mut ctx, &mut el);
        assert_eq!(v2.get_node(&el).get_text(&ctx), Some("B:1"));
    }

    fn label(s: &str) -> crate::ui::widgets::Text<()> {
        text(s)
    }

    fn texts(ctx: &Context, parent: Node) -> Vec<String> {
        parent
            .children(ctx)
            .into_iter()
            .map(|n| n.get_text(ctx).unwrap_or("<box>").to_owned())
            .collect()
    }

    /// A scope whose root node is replaced when `left` changes.
    fn swapping(left: &Signal<bool>) -> impl View<(), Message = ()> + use<> {
        let left = left.clone();
        scope(move || {
            if left.get() {
                Either::Left(label("left"))
            } else {
                Either::Right(column((label("right"),)))
            }
        })
    }

    /// A scope that has no node at all while `shown` is false.
    fn optional(shown: &Signal<bool>) -> impl View<(), Message = ()> + use<> {
        let shown = shown.clone();
        scope(move || shown.get().then(|| label("mid")))
    }

    fn mount<V: View<()>>(view: &V, ctx: &mut Context) -> (V::Element, Node) {
        let el = view.build(ctx);
        let root = view.get_node(&el);
        ctx.root_attach(root);
        (el, root)
    }

    #[test]
    fn test_scope_mounts_content_that_starts_without_a_node() {
        let mut ctx = Context::new();
        let shown = signal(false);

        let hidden = {
            let shown = shown.clone();
            scope::<(), _, _>(move || crate::ui::presence(shown.get(), label("mid")))
        };
        let in_tuple = column((label("a"), optional(&shown), label("z")));
        let in_presence = column((label("a"), hidden, label("z")));
        let in_keyed = column(crate::ui::keyed_sequence([
            crate::ui::keyed(0, label("a").boxed()),
            crate::ui::keyed(1, optional(&shown).boxed()),
            crate::ui::keyed(2, label("z").boxed()),
        ]));
        let in_vec = column(vec![
            label("a").boxed(),
            optional(&shown).boxed(),
            label("z").boxed(),
        ]);

        let (mut el1, root1) = mount(&in_tuple, &mut ctx);
        let (mut el2, root2) = mount(&in_presence, &mut ctx);
        let (mut el3, root3) = mount(&in_keyed, &mut ctx);
        let (mut el4, root4) = mount(&in_vec, &mut ctx);

        shown.set(true);
        in_tuple.recompose(&mut el1, &mut ctx, None, None);
        in_presence.recompose(&mut el2, &mut ctx, None, None);
        in_keyed.recompose(&mut el3, &mut ctx, None, None);
        in_vec.recompose(&mut el4, &mut ctx, None, None);
        for root in [root1, root2, root3, root4] {
            assert_eq!(texts(&ctx, root), ["a", "mid", "z"]);
        }

        // Off and on again.
        shown.set(false);
        in_tuple.recompose(&mut el1, &mut ctx, None, None);
        assert_eq!(texts(&ctx, root1), ["a", "z"]);
        shown.set(true);
        in_tuple.recompose(&mut el1, &mut ctx, None, None);
        assert_eq!(texts(&ctx, root1), ["a", "mid", "z"]);
    }

    #[test]
    fn test_scope_neighbours_mounted_together_keep_their_order() {
        let mut ctx = Context::new();
        let shown = signal(false);
        let view = column((optional(&shown), swapping(&shown), optional(&shown)));
        let (mut el, root) = mount(&view, &mut ctx);
        assert_eq!(texts(&ctx, root), ["<box>"]);

        shown.set(true);
        view.recompose(&mut el, &mut ctx, None, None);
        assert_eq!(texts(&ctx, root), ["mid", "left", "mid"]);
    }

    #[test]
    fn test_scope_without_a_node_at_the_root() {
        let mut ctx = Context::new();
        let shown = signal(false);
        let view = optional(&shown);
        let (mut el, _) = mount(&view, &mut ctx);

        for _ in 0..2 {
            shown.set(true);
            view.recompose(&mut el, &mut ctx, None, None);
            let node = view.get_node(&el);
            assert_eq!(node.get_text(&ctx), Some("mid"));
            assert_eq!(ctx.layout.root, Some(node.0));

            shown.set(false);
            view.recompose(&mut el, &mut ctx, None, None);
        }
    }

    #[test]
    fn test_recompose_reaches_scopes_in_resize_morph_scope_and_hidden_layer() {
        use crate::layer::ActiveLayerId;
        let mut ctx = Context::new();
        let n = signal(1);
        let counter = || {
            let n = n.clone();
            scope::<(), _, _>(move || text::<_, ()>(n.get().to_string()))
        };

        let resize = counter().on_resize(|_, _| None);
        let morph = column(crate::ui::morph_scope(counter()));
        let layered =
            crate::ui::layer(label("base"), false, counter()).layer_id(ActiveLayerId::Modal);
        let (mut resize_el, _) = mount(&resize, &mut ctx);
        let (mut morph_el, morph_root) = mount(&morph, &mut ctx);
        let (mut layer_el, _) = mount(&layered, &mut ctx);

        n.set(2);
        resize.recompose(&mut resize_el, &mut ctx, None, None);
        morph.recompose(&mut morph_el, &mut ctx, None, None);
        layered.recompose(&mut layer_el, &mut ctx, None, None);

        assert_eq!(resize.get_node(&resize_el).get_text(&ctx), Some("2"));
        assert_eq!(texts(&ctx, morph_root.children(&ctx)[0]), ["2"]);
        let content = ctx.modal_layer.state.root_node.unwrap();
        assert_eq!(content.get_text(&ctx), Some("2"));
    }

    #[test]
    fn test_wrappers_follow_a_scope_that_replaces_its_node() {
        use crate::FocusableExt;
        use crate::accessibility::AccessibleViewExt;
        use crate::ui::{MorphViewExt, ViewStyleExt};
        let mut ctx = Context::new();
        let left = signal(true);
        let view = column((
            swapping(&left)
                .focusable()
                .accessible_label("name")
                .style(Style::new().width(Size::px(123.0))),
            swapping(&left).morph("hero"),
            crate::ui::presence::<_, ()>(true, swapping(&left)),
        ));
        let (mut el, root) = mount(&view, &mut ctx);
        let old = root.children(&ctx);

        left.set(false);
        view.recompose(&mut el, &mut ctx, None, None);
        let new = root.children(&ctx);
        assert_eq!(new.len(), 3);
        assert!(old.iter().all(|n| !new.contains(n)));

        assert_eq!(new[0].get_constraints(&ctx).unwrap().width, Size::px(123.0));
        assert!(new[0].get_accessible(&ctx).is_some());
        assert_eq!(ctx.focusable_nodes, [new[0]]);
        assert_eq!(ctx.morph_nodes_by_id[&"hero".into()], [new[1]]);
        assert_eq!(view.children.2.get_node(&el.1.2), new[2]);
    }

    #[test]
    fn test_router_and_overlay_follow_a_scope_that_replaces_its_node() {
        let mut ctx = Context::new();
        let left = signal(true);

        let router = crate::ui::router::<_, _, ()>(0, swapping(&left));
        let (mut router_el, router_root) = mount(&router, &mut ctx);
        let overlay =
            crate::ui::overlay::<_, _, ()>(swapping(&left), swapping(&left)).is_open(true);
        let (mut overlay_el, overlay_root) = mount(&overlay, &mut ctx);
        let old_flyout = overlay_root.children(&ctx)[1];
        let lifted = old_flyout.get_constraints(&ctx).unwrap();

        left.set(false);
        router.recompose(&mut router_el, &mut ctx, None, None);
        overlay.recompose(&mut overlay_el, &mut ctx, None, None);

        assert_eq!(router_root.children(&ctx), [router_el.current_node]);

        let children = overlay_root.children(&ctx);
        assert_eq!(children.len(), 2);
        assert_ne!(children[1], old_flyout);
        let flyout = children[1].get_constraints(&ctx).unwrap();
        assert_eq!(flyout.z_index, lifted.z_index);
        assert!(flyout.unclipped);
        assert_eq!(ctx.overlay_layer.state.root_node, Some(children[1]));
    }

    /// Rebuilds `view(false)` into `view(true)` and back, from above, and
    /// returns the texts under `inside` each time.
    fn toggled<V: View<()>>(
        view: impl Fn(bool) -> V,
        inside: impl Fn(&Context, Node) -> Node,
    ) -> [Vec<String>; 3] {
        let mut ctx = Context::new();
        let (off, on) = (view(false), view(true));
        let (mut el, root) = mount(&off, &mut ctx);
        let before = texts(&ctx, inside(&ctx, root));
        on.rebuild(&off, &mut ctx, &mut el);
        let shown = texts(&ctx, inside(&ctx, root));
        off.rebuild(&on, &mut ctx, &mut el);
        [before, shown, texts(&ctx, inside(&ctx, root))]
    }

    #[test]
    fn test_rebuild_mounts_content_that_starts_without_a_node_in_sequences() {
        use crate::accessibility::AccessibleViewExt;
        let expected = [vec!["a", "z"], vec!["a", "mid", "z"], vec!["a", "z"]];
        let mid = |on: bool| on.then(|| label("mid"));
        let root = |_: &Context, n: Node| n;

        let in_vec = toggled(
            |on| {
                column(vec![
                    label("a").boxed(),
                    mid(on).boxed(),
                    label("z").boxed(),
                ])
            },
            root,
        );
        assert_eq!(in_vec, expected);
        let accessible = toggled(
            |on| column((label("a"), mid(on).accessible_label("m"), label("z"))),
            root,
        );
        assert_eq!(accessible, expected);
        let in_tooltip = toggled(
            |on| {
                let mid = crate::ui::widgets::tooltip(mid(on), "tip");
                column((label("a"), mid, label("z")))
            },
            root,
        );
        assert_eq!(in_tooltip, expected);
    }

    #[test]
    fn test_rebuild_switches_either_away_from_a_side_without_a_node() {
        let either = |on: bool| {
            if on {
                Either::Right(label("right"))
            } else {
                Either::Left(None::<crate::ui::widgets::Text<()>>)
            }
        };
        let expected = [vec!["a", "z"], vec!["a", "right", "z"], vec!["a", "z"]];
        let in_tuple = toggled(|on| column((label("a"), either(on), label("z"))), |_, n| n);
        assert_eq!(in_tuple, expected);
        let in_vec = toggled(
            |on| {
                column(vec![
                    label("a").boxed(),
                    either(on).boxed(),
                    label("z").boxed(),
                ])
            },
            |_, n| n,
        );
        assert_eq!(in_vec, expected);
        let alone = toggled(|on| column(either(on)), |_, n| n);
        assert_eq!(alone, [vec![], vec!["right"], vec![]]);
    }

    #[test]
    fn test_rebuild_mounts_content_that_starts_without_a_node_in_containers() {
        use crate::ui::widgets::{csd_frame, safe_area, scroll_view};
        let expected = [vec![], vec!["mid"], vec![]];
        let mid = |on: bool| on.then(|| label("mid"));
        let root = |_: &Context, n: Node| n;
        let child = |i: usize| move |ctx: &Context, n: Node| n.children(ctx)[i];

        assert_eq!(toggled(|on| scroll_view(mid(on)), root), expected);
        assert_eq!(toggled(|on| safe_area(mid(on)), root), expected);
        assert_eq!(toggled(|on| csd_frame(mid(on)), child(0)), expected);
        assert_eq!(
            toggled(|on| crate::ui::router::<_, _, ()>(0, mid(on)), root),
            expected
        );
        let anchor = |on| crate::ui::overlay::<_, _, ()>(mid(on), label("fly")).is_open(true);
        assert_eq!(
            toggled(anchor, root),
            [vec!["fly"], vec!["mid", "fly"], vec!["fly"]]
        );
        let flyout = |on| crate::ui::overlay::<_, _, ()>(label("a"), mid(on)).is_open(true);
        assert_eq!(
            toggled(flyout, root),
            [vec!["a"], vec!["a", "mid"], vec!["a"]]
        );
        let base = |on| crate::ui::layer(mid(on), true, label("top"));
        assert_eq!(
            toggled(base, root),
            [vec!["<box>"], vec!["mid", "<box>"], vec!["<box>"]]
        );
        let content = |on| crate::ui::layer(label("base"), true, mid(on));
        let wrapper = |ctx: &Context, n: Node| n.children(ctx)[1].children(ctx)[1];
        assert_eq!(toggled(content, wrapper), expected);
    }

    #[test]
    fn test_rebuild_attaches_content_that_starts_without_a_node_at_the_root() {
        let mut ctx = Context::new();
        let view = |on: bool| on.then(|| label("mid"));
        let (mut el, _) = mount(&view(false), &mut ctx);
        for _ in 0..2 {
            crate::ui::rebuild_root::<(), _>(&view(true), &view(false), &mut ctx, &mut el);
            let node = View::<()>::get_node(&view(true), &el);
            assert_eq!(node.get_text(&ctx), Some("mid"));
            assert_eq!(ctx.layout.root, Some(node.0));
            crate::ui::rebuild_root::<(), _>(&view(false), &view(true), &mut ctx, &mut el);
        }
    }

    #[test]
    fn test_rebuild_mounts_virtual_list_rows_that_start_without_a_node() {
        let mut ctx = Context::new();
        let list = |on: bool| {
            crate::ui::widgets::virtual_list(vec![0, 1, 2], 20.0, move |i: usize, _: &i32| {
                (on || i == 2).then(|| label(&i.to_string()))
            })
        };
        let (off, on) = (list(false), list(true));
        let (mut el, root) = mount(&off, &mut ctx);
        View::<()>::rebuild(&on, &off, &mut ctx, &mut el);
        let content = root.children(&ctx)[0];
        assert_eq!(texts(&ctx, content), ["<box>", "0", "1", "2", "<box>"]);
    }

    #[test]
    fn test_wrappers_follow_a_node_mounted_or_replaced_by_a_rebuild() {
        use crate::FocusableExt;
        use crate::accessibility::AccessibleViewExt;
        use crate::ui::{MorphViewExt, ViewStyleExt};
        let mut ctx = Context::new();
        let wrapped = |on: Option<bool>| {
            let side = on.map(|left| {
                if left {
                    Either::Left(label("left"))
                } else {
                    Either::Right(column((label("right"),)))
                }
            });
            column(vec![
                side.focusable()
                    .accessible_label("name")
                    .morph("hero")
                    .style(Style::new().width(Size::px(123.0))),
            ])
        };
        let mut prev = wrapped(None);
        let (mut el, root) = mount(&prev, &mut ctx);
        assert!(ctx.focusable_nodes.is_empty());

        for on in [Some(true), Some(false), Some(true)] {
            let next = wrapped(on);
            next.rebuild(&prev, &mut ctx, &mut el);
            prev = next;
            let nodes = root.children(&ctx);
            assert_eq!(nodes.len(), 1);
            let width = nodes[0].get_constraints(&ctx).unwrap().width;
            assert_eq!(width, Size::px(123.0));
            assert!(nodes[0].get_accessible(&ctx).is_some());
            assert_eq!(ctx.focusable_nodes, nodes);
            assert_eq!(ctx.morph_nodes_by_id[&"hero".into()], nodes);
        }
    }

    #[test]
    fn test_router_and_overlay_follow_a_node_replaced_by_a_rebuild() {
        let mut ctx = Context::new();
        let side = |left: bool| {
            if left {
                Either::Left(label("left"))
            } else {
                Either::Right(column((label("right"),)))
            }
        };
        let router = |left| crate::ui::router::<_, _, ()>(0, side(left));
        let (mut el, root) = mount(&router(true), &mut ctx);
        View::<()>::rebuild(&router(false), &router(true), &mut ctx, &mut el);
        assert_eq!(root.children(&ctx), [el.current_node]);

        let overlay = |left| crate::ui::overlay::<_, _, ()>(label("a"), side(left)).is_open(true);
        let (mut el, root) = mount(&overlay(true), &mut ctx);
        let lifted = root.children(&ctx)[1].get_constraints(&ctx).unwrap();
        View::<()>::rebuild(&overlay(false), &overlay(true), &mut ctx, &mut el);
        let flyout = root.children(&ctx)[1];
        let placed = flyout.get_constraints(&ctx).unwrap();
        assert_eq!(placed.z_index, lifted.z_index);
        assert!(placed.unclipped);
        assert_eq!(ctx.overlay_layer.state.root_node, Some(flyout));
    }

    #[test]
    fn test_tooltip_survives_a_scope_that_replaces_its_node() {
        use crate::ui::widgets::tooltip;
        let mut ctx = Context::new();
        let left = signal(true);
        let view = tooltip(swapping(&left), "tip").delay_ms(0);
        let (mut el, node) = mount(&view, &mut ctx);
        let hover = |el: &mut _, node, ctx: &mut Context| {
            let event = Event::CursorMoved {
                x: 0.0,
                y: 0.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![node],
            };
            view.handle_event(el, &(), event, ctx);
        };
        hover(&mut el, node, &mut ctx);
        assert_eq!(texts(&ctx, node), ["tip"]);

        left.set(false);
        view.recompose(&mut el, &mut ctx, None, None);
        let node = view.get_node(&el);
        assert_eq!(texts(&ctx, node), ["right"]);
        hover(&mut el, node, &mut ctx);
        assert_eq!(texts(&ctx, node), ["right", "tip"]);
    }

    #[test]
    fn test_derived_equal_result_stops_scopes_and_deriveds() {
        let mut ctx = Context::new();
        let n = signal(1);
        let runs = Arc::new([const { AtomicUsize::new(0) }; 3]);
        let count = |i: usize| runs[i].load(Ordering::Relaxed);

        let (n2, r) = (n.clone(), Arc::clone(&runs));
        let big = derived(move || {
            r[0].fetch_add(1, Ordering::Relaxed);
            n2.get() > 100
        });
        let r = Arc::clone(&runs);
        let name = derived(move || {
            r[1].fetch_add(1, Ordering::Relaxed);
            if big.get() { "big" } else { "small" }
        });
        let r = Arc::clone(&runs);
        let view = scope(move || {
            r[2].fetch_add(1, Ordering::Relaxed);
            label(name.get())
        });
        let (mut el, node) = mount(&view, &mut ctx);
        assert_eq!([count(0), count(1), count(2)], [1, 1, 1]);

        // Each write reaches the scope, and stops at the first equal result.
        for i in 2..5 {
            n.set(i);
            assert!(ctx.reactive.take_has_dirty());
            view.recompose(&mut el, &mut ctx, None, None);
            assert_eq!([count(0), count(1), count(2)], [i as usize, 1, 1]);
        }

        n.set(200);
        assert!(ctx.reactive.take_has_dirty());
        view.recompose(&mut el, &mut ctx, None, None);
        assert_eq!([count(0), count(1), count(2)], [5, 2, 2]);
        assert_eq!(node.get_text(&ctx), Some("big"));
    }

    #[test]
    fn test_unchanged_scope_still_recomposes_the_scopes_inside() {
        let mut ctx = Context::new();
        let n = signal(1);
        let (outer, inner) = (n.clone(), n.clone());
        let positive = derived(move || outer.get() > 0);
        let view = scope(move || {
            positive.get();
            let n = inner.clone();
            column((scope(move || text::<_, ()>(n.get().to_string())),))
        });
        let (mut el, root) = mount(&view, &mut ctx);
        n.set(2);
        view.recompose(&mut el, &mut ctx, None, None);
        assert_eq!(texts(&ctx, root), ["2"]);
    }

    #[test]
    fn test_derived_created_by_the_builder_keeps_the_scope_updating() {
        let mut ctx = Context::new();
        let n = signal(1);
        let n2 = n.clone();
        let view = scope(move || {
            let n = n2.clone();
            text::<_, ()>(derived(move || n.get() * 10).get().to_string())
        });
        let (mut el, node) = mount(&view, &mut ctx);
        for i in 2..4 {
            n.set(i);
            view.recompose(&mut el, &mut ctx, None, None);
            assert_eq!(node.get_text(&ctx), Some((i * 10).to_string().as_str()));
        }
    }

    #[test]
    fn test_derived_read_waits_for_a_computation_on_another_thread() {
        use std::sync::mpsc;
        let n = signal(1);
        let (started_tx, started) = mpsc::channel();
        let (release, release_rx) = mpsc::channel::<()>();
        let gates = Mutex::new((started_tx, release_rx));
        let n2 = n.clone();
        let d = derived(move || {
            let v = n2.get();
            if v == 2 {
                let gates = gates.lock().unwrap();
                gates.0.send(()).unwrap();
                gates.1.recv().unwrap();
            }
            v
        });
        assert_eq!(d.get(), 1);
        n.set(2);

        let computing = std::thread::spawn({
            let d = d.clone();
            move || d.get()
        });
        started.recv().unwrap();
        let (read_tx, read) = mpsc::channel();
        let reading = std::thread::spawn(move || read_tx.send(d.get()).unwrap());
        // Nothing to read while the value is being computed.
        let early = read.recv_timeout(std::time::Duration::from_millis(50));
        release.send(()).unwrap();
        assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout));
        assert_eq!(read.recv().unwrap(), 2);
        assert_eq!(computing.join().unwrap(), 2);
        reading.join().unwrap();
    }

    #[test]
    fn test_derived_panics_on_each_read_until_it_can_compute() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let n = signal(1);
        let n2 = n.clone();
        let d = derived(move || {
            let v = n2.get();
            assert_ne!(v, 2, "expected by the test");
            v
        });
        let d2 = d.clone();
        let doubled = derived(move || d2.get() * 2);
        assert_eq!(doubled.get(), 2);

        n.set(2);
        for _ in 0..2 {
            assert!(catch_unwind(AssertUnwindSafe(|| d.get())).is_err());
            assert!(catch_unwind(AssertUnwindSafe(|| doubled.get())).is_err());
        }
        n.set(3);
        assert_eq!(d.get(), 3);
        assert_eq!(doubled.get(), 6);
    }

    #[test]
    fn test_derived_never_misses_a_write_from_another_thread() {
        let mut ctx = Context::new();
        for _ in 0..200 {
            let n = signal(0);
            let n2 = n.clone();
            let half = derived(move || n2.get() / 2);
            let half2 = half.clone();
            let view = scope(move || text::<_, ()>(half2.get().to_string()));
            let (mut el, node) = mount(&view, &mut ctx);
            let writer = std::thread::spawn(move || (1..=50).for_each(|i| n.set(i)));
            while !writer.is_finished() {
                half.get();
                view.recompose(&mut el, &mut ctx, None, None);
            }
            writer.join().unwrap();
            view.recompose(&mut el, &mut ctx, None, None);
            assert_eq!(node.get_text(&ctx), Some("25"));
        }
    }

    #[test]
    fn test_memoize_runs_on_new_parameters_and_on_signals_it_read() {
        let mut ctx = Context::new();
        let (n, other) = (signal(1), signal(1));
        let runs = Arc::new(AtomicUsize::new(0));
        let make = |width: i32| {
            let (n, other, runs) = (n.clone(), other.clone(), Arc::clone(&runs));
            memoize(width, move |width| {
                runs.fetch_add(1, Ordering::Relaxed);
                // Read only when wide, so tracked only then.
                let other = if *width > 10 { other.get() } else { 0 };
                text::<_, ()>(format!("{width}:{}:{other}", n.get()))
            })
        };
        let v1 = make(5);
        let (mut el, node) = mount(&v1, &mut ctx);
        assert_eq!(runs.load(Ordering::Relaxed), 1);

        // Equal parameters: skipped. A signal it did not read: not even dirty.
        let v2 = make(5);
        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
        other.set(2);
        assert!(!ctx.reactive.take_has_dirty());
        assert_eq!(runs.load(Ordering::Relaxed), 1);

        n.set(2);
        assert!(ctx.reactive.take_has_dirty());
        View::<()>::recompose(&v2, &mut el, &mut ctx, None, None);
        assert_eq!(node.get_text(&ctx), Some("5:2:0"));

        // A write followed by a rebuild from above, equal parameters or not.
        n.set(3);
        let v3 = make(5);
        View::<()>::rebuild(&v3, &v2, &mut ctx, &mut el);
        assert_eq!(node.get_text(&ctx), Some("5:3:0"));
        let v4 = make(20);
        View::<()>::rebuild(&v4, &v3, &mut ctx, &mut el);
        assert_eq!(node.get_text(&ctx), Some("20:3:2"));
        assert_eq!(runs.load(Ordering::Relaxed), 4);

        // The rebuild took the write into account: nothing left to do.
        View::<()>::recompose(&v4, &mut el, &mut ctx, None, None);
        assert_eq!(runs.load(Ordering::Relaxed), 4);
        other.set(3);
        View::<()>::recompose(&v4, &mut el, &mut ctx, None, None);
        assert_eq!(node.get_text(&ctx), Some("20:3:3"));
    }

    #[test]
    fn test_memoize_replaces_its_node_in_place() {
        let mut ctx = Context::new();
        let shown = signal(false);
        let s = shown.clone();
        let view = column((
            label("a"),
            memoize((), move |_| s.get().then(|| label("b"))),
            label("c"),
        ));
        let (mut el, root) = mount(&view, &mut ctx);
        assert_eq!(texts(&ctx, root), ["a", "c"]);
        shown.set(true);
        View::<()>::recompose(&view, &mut el, &mut ctx, None, None);
        assert_eq!(texts(&ctx, root), ["a", "b", "c"]);
        shown.set(false);
        View::<()>::recompose(&view, &mut el, &mut ctx, None, None);
        assert_eq!(texts(&ctx, root), ["a", "c"]);
    }
}
