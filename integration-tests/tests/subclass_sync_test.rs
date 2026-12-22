// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Rust subclasses declared `sync`, which C++ may call from any thread.
//!
//! Every test here is named `test_sync_subclass_*`, which is how the
//! ThreadSanitizer job picks them out.

use crate::code_checkers::{
    make_checks, make_no_shared_to_unique_cast_checker, make_string_finder, CppMatcher,
};
use autocxx_integration_tests::{
    do_run_test, do_run_test_manual, run_test_ex, run_test_expect_fail_with_errors_ex, CodeChecker,
};
use indoc::indoc;
use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::Token;

/// A superclass with each kind of virtual method - pure and not, `const` and
/// not - and C++ which calls them from threads of its own.
const LISTENER: &str = indoc! {"
    #include <atomic>
    #include <cstdint>
    #include <memory>
    #include <thread>
    #include <vector>

    class fx_Listener {
    public:
        fx_Listener() {}
        virtual ~fx_Listener() {}
        virtual uint32_t on_value(uint32_t v) const = 0;
        virtual void on_event(uint32_t v) = 0;
        virtual uint32_t scale(uint32_t v) { return v * 2u; }
        virtual uint32_t offset() const { return 7u; }
    };

    // Calls every virtual method of `l` `calls` times from each of `threads`
    // threads at once, and adds up what `on_value` returned.
    inline uint32_t fx_call_from_threads(const fx_Listener& l, uint32_t threads, uint32_t calls) {
        fx_Listener* target = const_cast<fx_Listener*>(&l);
        std::atomic<uint32_t> total(0u);
        std::vector<std::thread> workers;
        for (uint32_t t = 0u; t < threads; ++t) {
            workers.emplace_back([target, &total, calls, t]() {
                for (uint32_t i = 0u; i < calls; ++i) {
                    target->on_event(t);
                    total.fetch_add(target->on_value(1u));
                    if (target->scale(i) != i * 2u + 1u || target->offset() != 8u) {
                        total.fetch_add(1000000u);
                    }
                }
            });
        }
        for (std::thread& w : workers) {
            w.join();
        }
        return total.load();
    }

    // As `fx_call_from_threads`, for a listener C++ owns, which is destroyed
    // on a thread of its own afterwards.
    inline uint32_t fx_run_owned(std::unique_ptr<fx_Listener> l, uint32_t threads, uint32_t calls) {
        uint32_t total = fx_call_from_threads(*l, threads, calls);
        fx_Listener* raw = l.release();
        std::thread([raw]() { delete raw; }).join();
        return total;
    }

    // Calls `on_event(v)` once, from a new thread.
    inline void fx_call_once_on_thread(const fx_Listener& l, uint32_t v) {
        fx_Listener* target = const_cast<fx_Listener*>(&l);
        std::thread([target, v]() { target->on_event(v); }).join();
    }

    // Calls back into `l` from inside one of its own methods.
    inline uint32_t fx_reenter(const fx_Listener& l) {
        const_cast<fx_Listener&>(l).on_event(0u);
        return l.on_value(5u);
    }

    inline std::thread& fx_worker() {
        static std::thread worker;
        return worker;
    }

    // Starts a thread which calls `on_event(v)` once; `fx_join_worker` waits
    // for it.
    inline void fx_start_worker(const fx_Listener& l, uint32_t v) {
        fx_Listener* target = const_cast<fx_Listener*>(&l);
        fx_worker() = std::thread([target, v]() { target->on_event(v); });
    }

    inline void fx_join_worker() {
        fx_worker().join();
    }
"};

fn listener_directives(subclasses: TokenStream) -> TokenStream {
    quote! {
        generate!("fx_call_from_threads")
        generate!("fx_run_owned")
        generate!("fx_call_once_on_thread")
        generate!("fx_reenter")
        generate!("fx_start_worker")
        generate!("fx_join_worker")
        #subclasses
    }
}

/// A `sync` subclass of `fx_Listener` which counts what happens to it: calls,
/// and the thread its destructor ran on.
fn counter_rust() -> TokenStream {
    quote! {
        use autocxx::subclass::prelude::*;
        use ffi::{fx_Listener_sync_methods, fx_Listener_sync_supers};
        use std::sync::LazyLock;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Barrier, Mutex};
        use std::thread::ThreadId;

        static DROPS: AtomicU32 = AtomicU32::new(0);
        static DROP_THREAD: Mutex<Option<ThreadId>> = Mutex::new(None);
        static ENTERED: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(2));
        static RELEASED: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(2));

        fn drops() -> u32 {
            DROPS.load(Ordering::SeqCst)
        }

        fn drop_thread() -> Option<ThreadId> {
            *DROP_THREAD.lock().expect("drop thread lock")
        }

        #[autocxx::subclass::subclass(sync, self_owned)]
        pub struct Counter {
            events: AtomicU32,
            values: AtomicU32,
            /// `on_event` deletes the pair when it receives this.
            delete_on: AtomicU32,
        }

        impl Default for Counter {
            fn default() -> Self {
                Self {
                    events: AtomicU32::new(0),
                    values: AtomicU32::new(0),
                    delete_on: AtomicU32::new(u32::MAX),
                    cpp_peer: Default::default(),
                }
            }
        }

        impl Counter {
            fn new() -> Self {
                Self::default()
            }
        }

        impl Drop for Counter {
            fn drop(&mut self) {
                DROPS.fetch_add(1, Ordering::SeqCst);
                *DROP_THREAD.lock().expect("drop thread lock") = Some(std::thread::current().id());
            }
        }

        impl fx_Listener_sync_methods for Counter {
            fn on_value(&self, v: u32) -> u32 {
                self.values.fetch_add(1, Ordering::SeqCst);
                v
            }
            fn on_event(&self, v: u32) {
                self.events.fetch_add(1, Ordering::SeqCst);
                match v {
                    // Re-entrant: C++ calls straight back into this object.
                    42 => {
                        assert_eq!(ffi::fx_reenter(self.as_ref()), 5);
                    }
                    // Held in flight until the test says otherwise.
                    99 => {
                        ENTERED.wait();
                        RELEASED.wait();
                    }
                    _ => {}
                }
                if v == self.delete_on.load(Ordering::SeqCst) {
                    self.delete_self();
                }
            }
            fn scale(&self, v: u32) -> u32 {
                fx_Listener_sync_supers::scale_super(self, v) + 1
            }
            fn offset(&self) -> u32 {
                fx_Listener_sync_supers::offset_super(self) + 1
            }
        }
    }
}

fn run_counter_test(main: TokenStream, code_checker: Option<CodeChecker>) {
    run_test_ex(
        "",
        LISTENER,
        main,
        listener_directives(quote! { subclass!("fx_Listener", Counter, sync) }),
        None,
        code_checker,
        Some(counter_rust()),
    );
}

/// Eight threads at once, a thousand calls each, to every kind of virtual
/// method and to both kinds of `_super` helper.
#[test]
fn test_sync_subclass_rust_owned_called_from_threads() {
    run_counter_test(
        quote! {
            let counter = Counter::new_rust_owned(Counter::new());
            assert_eq!(ffi::fx_call_from_threads((*counter).as_ref(), 8, 1000), 8000);
            assert_eq!(counter.events.load(Ordering::SeqCst), 8000);
            assert_eq!(counter.values.load(Ordering::SeqCst), 8000);
            // The object is shared: other Rust threads may hold it too.
            let elsewhere = std::sync::Arc::clone(&counter);
            std::thread::spawn(move || {
                assert_eq!(ffi::fx_call_from_threads((*elsewhere).as_ref(), 2, 10), 20);
            })
            .join()
            .expect("thread");
            assert_eq!(drops(), 0);
            drop(counter);
            assert_eq!(drops(), 1);
        },
        // C++ never writes the field other threads read.
        Some(make_checks(vec![Box::new(CppMatcher::new(
            &["`obs` is never written"],
            &["obs = ::std::move(replacement)"],
        ))])),
    );
}

/// C++ owns the pair, calls it from its threads and destroys it on another.
#[test]
fn test_sync_subclass_cpp_owned_destroyed_on_another_thread() {
    run_counter_test(
        quote! {
            let peer = Counter::new_cpp_owned(Counter::new());
            let listener = Counter::as_fx_Listener_unique_ptr(peer);
            assert_eq!(ffi::fx_run_owned(listener, 4, 500), 2000);
            assert_eq!(drops(), 1);
            assert_ne!(drop_thread(), Some(std::thread::current().id()));
        },
        None,
    );
}

/// A self-owned pair outlives its `Arc` and deletes itself from a C++
/// thread, inside one of its own methods: it is destroyed when that call
/// returns, on that thread.
#[test]
fn test_sync_subclass_self_owned_deletes_itself_from_a_worker() {
    run_counter_test(
        quote! {
            let counter = Counter::new_self_owned(Counter::new());
            counter.delete_on.store(3, Ordering::SeqCst);
            let listener: *const ffi::fx_Listener = (*counter).as_ref();
            drop(counter);
            assert_eq!(drops(), 0);
            // SAFETY: the pair owns itself until `on_event(3)`.
            let listener = unsafe { &*listener };
            ffi::fx_call_once_on_thread(listener, 1);
            assert_eq!(drops(), 0);
            ffi::fx_call_once_on_thread(listener, 3);
            assert_eq!(drops(), 1);
            assert_ne!(drop_thread(), Some(std::thread::current().id()));
        },
        None,
    );
}

/// The owner drops the last `Arc` while a C++ thread is inside one of the
/// object's methods: the call keeps it alive, and it is destroyed on that
/// thread when the call returns.
#[test]
fn test_sync_subclass_owner_drops_mid_flight() {
    run_counter_test(
        quote! {
            let counter = Counter::new_rust_owned(Counter::new());
            ffi::fx_start_worker((*counter).as_ref(), 99);
            ENTERED.wait();
            drop(counter);
            assert_eq!(drops(), 0, "the call in flight keeps the object alive");
            RELEASED.wait();
            ffi::fx_join_worker();
            assert_eq!(drops(), 1);
            assert_ne!(drop_thread(), Some(std::thread::current().id()));
        },
        None,
    );
}

/// C++ calls back into the object from inside one of its methods, which a
/// subclass that is not `sync` refuses at runtime.
#[test]
fn test_sync_subclass_reentrant_calls() {
    run_counter_test(
        quote! {
            let counter = Counter::new_rust_owned(Counter::new());
            ffi::fx_call_once_on_thread((*counter).as_ref(), 42);
            assert_eq!(counter.events.load(Ordering::SeqCst), 2);
            assert_eq!(counter.values.load(Ordering::SeqCst), 1);
        },
        None,
    );
}

/// The `Default` constructors, in each ownership mode.
#[test]
fn test_sync_subclass_default_constructors() {
    run_counter_test(
        quote! {
            let counter = Counter::default_rust_owned();
            assert_eq!(ffi::fx_call_from_threads((*counter).as_ref(), 2, 10), 20);
            drop(counter);
            assert_eq!(drops(), 1);

            let listener = Counter::as_fx_Listener_unique_ptr(Counter::default_cpp_owned());
            assert_eq!(ffi::fx_run_owned(listener, 2, 10), 20);
            assert_eq!(drops(), 2);

            let counter = Counter::default_self_owned();
            counter.delete_on.store(3, Ordering::SeqCst);
            let listener: *const ffi::fx_Listener = (*counter).as_ref();
            drop(counter);
            assert_eq!(drops(), 2);
            // SAFETY: the pair owns itself until `on_event(3)`.
            let listener = unsafe { &*listener };
            ffi::fx_call_once_on_thread(listener, 3);
            assert_eq!(drops(), 3);
        },
        None,
    );
}

/// The superclass implements its own `sync` traits, so code generic over
/// them takes the C++ type as it takes a subclass. Calls through the
/// superclass dispatch to the subclass's overrides.
#[test]
fn test_sync_subclass_superclass_implements_its_sync_methods() {
    run_counter_test(
        quote! {
            fn drive<T: fx_Listener_sync_methods + ?Sized>(listener: &T) -> u32 {
                listener.on_event(3);
                listener.on_value(1) + listener.scale(2) + listener.offset()
            }
            let counter = Counter::new_rust_owned(Counter::new());
            let listener: &ffi::fx_Listener = (*counter).as_ref();
            assert_eq!(drive(listener), 1 + 5 + 8);
            assert_eq!(drive(&*counter), 1 + 5 + 8);
            assert_eq!(counter.events.load(Ordering::SeqCst), 2);
        },
        None,
    );
}

/// The same for a superclass which is not abstract, made by C++ alone: its
/// methods which are not `const` take `&self` too, from several threads at
/// once and re-entrantly.
#[test]
fn test_sync_subclass_concrete_superclass_implements_its_sync_methods() {
    let hdr = indoc! {"
        #include <atomic>
        #include <cstdint>
        #include <memory>
        class fx_Gauge {
        public:
            fx_Gauge() {}
            fx_Gauge(const fx_Gauge&) = delete;
            fx_Gauge& operator=(const fx_Gauge&) = delete;
            virtual ~fx_Gauge() {}
            virtual uint32_t read() const { return bumps.load(); }
            virtual uint32_t bump(uint32_t v) { return bumps.fetch_add(v) + v; }
        private:
            std::atomic<uint32_t> bumps{0u};
        };
        inline std::unique_ptr<fx_Gauge> fx_make_gauge() {
            return std::make_unique<fx_Gauge>();
        }
        inline uint32_t fx_bump_ref(fx_Gauge& g) {
            return g.bump(1u);
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            fn bump_twice<T: fx_Gauge_sync_methods + ?Sized>(gauge: &T) -> u32 {
                gauge.bump(2);
                gauge.bump(3);
                gauge.read()
            }
            let made = ffi::fx_make_gauge();
            let gauge: &ffi::fx_Gauge = made.as_ref().expect("a gauge");
            assert_eq!(bump_twice(gauge), 5);
            assert_eq!(bump_twice(gauge), 10);
            let sub = MyGauge::new_rust_owned(MyGauge { cpp_peer: Default::default() });
            // Both calls reach `MyGauge`'s `read`, which scales the count by ten.
            assert_eq!(bump_twice(&*sub), 50);
            assert_eq!(bump_twice((*sub).as_ref()), 100);
            // `MyGauge::bump(7)` calls `bump(1)` on its superclass first.
            assert_eq!(fx_Gauge_sync_methods::bump((*sub).as_ref(), 7), 18);
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    let sub = std::sync::Arc::clone(&sub);
                    std::thread::spawn(move || {
                        for _ in 0..100 {
                            fx_Gauge_sync_methods::bump((*sub).as_ref(), 1);
                        }
                    })
                })
                .collect();
            for worker in workers {
                worker.join().expect("worker");
            }
            assert_eq!(fx_Gauge_sync_methods::read((*sub).as_ref()), 4180);
            // A C++ function taking `fx_Gauge&` gets a C++-owned one.
            let mut owned = MyGauge::as_fx_Gauge_unique_ptr(MyGauge::new_cpp_owned(MyGauge {
                cpp_peer: Default::default(),
            }));
            assert_eq!(ffi::fx_bump_ref(owned.pin_mut()), 1);
            assert_eq!(bump_twice(&*owned), 60);
        },
        quote! {
            generate!("fx_make_gauge")
            generate!("fx_bump_ref")
            subclass!("fx_Gauge", MyGauge, sync)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            use ffi::{fx_Gauge_sync_methods, fx_Gauge_sync_supers};

            #[autocxx::subclass::subclass(sync)]
            pub struct MyGauge {}

            impl fx_Gauge_sync_methods for MyGauge {
                fn read(&self) -> u32 {
                    fx_Gauge_sync_supers::read_super(self) * 10
                }
                fn bump(&self, v: u32) -> u32 {
                    if v == 7 {
                        let sup: &ffi::fx_Gauge = self.as_ref();
                        fx_Gauge_sync_methods::bump(sup, 1);
                    }
                    fx_Gauge_sync_supers::bump_super(self, v)
                }
            }
        }),
    );
}

/// A `sync` and a plain subclass of the same superclass, each with its own
/// traits.
#[test]
fn test_sync_subclass_beside_a_plain_one() {
    run_test_ex(
        "",
        LISTENER,
        quote! {
            let shared = Shared::new_rust_owned(Shared::default());
            assert_eq!(ffi::fx_call_from_threads((*shared).as_ref(), 4, 100), 400);
            let plain = Plain::new_rust_owned(Plain::default());
            // Let go of the borrow before C++ calls back in.
            let listener: *const ffi::fx_Listener = plain.borrow().as_ref();
            // SAFETY: `plain` owns the pair until the end of the test.
            assert_eq!(ffi::fx_reenter(unsafe { &*listener }), 5);
            assert_eq!(plain.borrow().events, 1);
        },
        listener_directives(quote! {
            subclass!("fx_Listener", Shared, sync)
            subclass!("fx_Listener", Plain)
        }),
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            use ffi::{fx_Listener_methods, fx_Listener_sync_methods};
            use std::sync::atomic::{AtomicU32, Ordering};

            #[autocxx::subclass::subclass(sync)]
            #[derive(Default)]
            pub struct Shared {
                events: AtomicU32,
            }

            impl fx_Listener_sync_methods for Shared {
                fn on_value(&self, v: u32) -> u32 {
                    v
                }
                fn on_event(&self, _v: u32) {
                    self.events.fetch_add(1, Ordering::SeqCst);
                }
                fn scale(&self, v: u32) -> u32 {
                    v * 2 + 1
                }
                fn offset(&self) -> u32 {
                    8
                }
            }

            #[autocxx::subclass::subclass]
            #[derive(Default)]
            pub struct Plain {
                events: u32,
            }

            impl fx_Listener_methods for Plain {
                fn on_value(&self, v: u32) -> u32 {
                    v
                }
                fn on_event(&mut self, _v: u32) {
                    self.events += 1;
                }
            }
        }),
    );
}

/// The fallible constructors, in each ownership mode, for a superclass whose
/// constructor throws.
#[test]
fn test_sync_subclass_fallible_constructors() {
    let cxx = indoc! {"
        fx_Risky::fx_Risky(uint32_t x) {
            if (x == 0u) throw std::runtime_error(\"fx refused\");
            a = x;
        }
    "};
    let hdr = indoc! {"
        #include <cstdint>
        #include <stdexcept>
        class fx_Risky {
        public:
            fx_Risky(uint32_t x);
            virtual ~fx_Risky() {}
            virtual uint32_t foo() const = 0;
            uint32_t get() const { return a; }
        private:
            uint32_t a = 0u;
        };
        inline uint32_t fx_ask(const fx_Risky& r) { return r.foo(); }
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            for arg in [0, 5] {
                let rust_owned = RiskySub::try_new_rust_owned(RiskySub::new(arg));
                let cpp_owned = RiskySub::try_new_cpp_owned(RiskySub::new(arg));
                let self_owned = RiskySub::try_new_self_owned(RiskySub::new(arg));
                if arg == 0 {
                    assert_eq!(rust_owned.err().map(|e| e.what().to_string()).as_deref(), Some("fx refused"));
                    assert!(cpp_owned.is_err());
                    assert!(self_owned.is_err());
                    assert_eq!(DROPS.load(Ordering::SeqCst), 3, "nothing is left behind");
                } else {
                    let rust_owned = rust_owned.ok().expect("5 is fine");
                    assert_eq!(ffi::fx_ask((*rust_owned).as_ref()), 5);
                    let self_owned = self_owned.ok().expect("5 is fine");
                    self_owned.delete_self();
                    drop(self_owned);
                    drop(cpp_owned);
                    drop(rust_owned);
                    assert_eq!(DROPS.load(Ordering::SeqCst), 6);
                }
            }
        },
        quote! {
            subclass!("fx_Risky", RiskySub, sync)
            generate!("fx_ask")
            throws!("RiskySubCpp::RiskySubCpp")
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            use ffi::fx_Risky_sync_methods;
            use std::sync::atomic::{AtomicU32, Ordering};

            static DROPS: AtomicU32 = AtomicU32::new(0);

            #[autocxx::subclass::subclass(sync, self_owned)]
            pub struct RiskySub {
                arg: u32,
            }

            impl RiskySub {
                fn new(arg: u32) -> Self {
                    Self { arg, cpp_peer: Default::default() }
                }
            }

            impl Drop for RiskySub {
                fn drop(&mut self) {
                    DROPS.fetch_add(1, Ordering::SeqCst);
                }
            }

            impl fx_Risky_sync_methods for RiskySub {
                fn foo(&self) -> u32 {
                    self.arg
                }
            }

            // SAFETY: returns the peer made with `peer_holder`.
            unsafe impl CppPeerConstructorSync<ffi::RiskySubCpp> for RiskySub {
                fn make_peer(
                    &mut self,
                    peer_holder: CppSubclassRustPeerHolderSync<Self>,
                ) -> cxx::UniquePtr<ffi::RiskySubCpp> {
                    self.try_make_peer(peer_holder).expect("the superclass constructor threw")
                }

                fn try_make_peer(
                    &mut self,
                    peer_holder: CppSubclassRustPeerHolderSync<Self>,
                ) -> Result<cxx::UniquePtr<ffi::RiskySubCpp>, autocxx::Exception> {
                    ffi::RiskySubCpp::new(peer_holder, self.arg)
                }
            }
        }),
    );
}

/// A `throws!` directive naming the peer's constructor, for a superclass whose
/// constructor takes no arguments: autocxx writes no
/// `CppPeerConstructorSync` impl and says so on the peer, and the author's
/// impl makes subclasses which C++ calls from several threads.
#[test]
fn test_sync_subclass_fallible_default_constructor() {
    let cxx = indoc! {"
        static std::atomic<bool> fx_armed(false);
        void fx_arm() { fx_armed.store(true); }
        void fx_disarm() { fx_armed.store(false); }
        fx_Touchy::fx_Touchy() {
            if (fx_armed.load()) throw std::runtime_error(\"fx superclass objected\");
        }
    "};
    let hdr = indoc! {"
        #include <atomic>
        #include <cstdint>
        #include <stdexcept>
        #include <thread>
        #include <vector>
        void fx_arm();
        void fx_disarm();
        class fx_Touchy {
        public:
            fx_Touchy();
            virtual ~fx_Touchy() {}
            virtual uint32_t foo() const = 0;
        };
        // Adds up what `foo` returns, called once from each of `threads`
        // threads at once.
        inline uint32_t fx_foo_from_threads(const fx_Touchy& t, uint32_t threads) {
            std::atomic<uint32_t> total(0u);
            std::vector<std::thread> workers;
            for (uint32_t i = 0u; i < threads; ++i) {
                workers.emplace_back([&t, &total]() { total.fetch_add(t.foo()); });
            }
            for (std::thread& w : workers) {
                w.join();
            }
            return total.load();
        }
    "};
    let note = [
        "autocxx has not written a `CppPeerConstructorSync` implementation for this subclass, \
         because a `throws!` directive names `TouchySubCpp`'s constructor",
        "Write the `unsafe impl`, with `try_make_peer` calling `TouchySubCpp::new`",
    ];
    run_test_ex(
        cxx,
        hdr,
        quote! {
            ffi::fx_disarm();
            let sub = TouchySub::try_new_rust_owned(TouchySub::default())
                .ok()
                .expect("the superclass constructor was disarmed");
            assert_eq!(ffi::fx_foo_from_threads((*sub).as_ref(), 4), 28);
            assert_eq!(sub.calls.load(Ordering::SeqCst), 4);
            let cpp_owned = TouchySub::as_fx_Touchy_unique_ptr(
                TouchySub::try_new_cpp_owned(TouchySub::default())
                    .ok()
                    .expect("the superclass constructor was disarmed"),
            );
            assert_eq!(ffi::fx_foo_from_threads(&cpp_owned, 2), 14);
            ffi::fx_arm();
            let err = TouchySub::try_new_rust_owned(TouchySub::default())
                .err()
                .expect("the superclass constructor threw");
            assert_eq!(err.what(), "fx superclass objected");
            ffi::fx_disarm();
        },
        quote! {
            subclass!("fx_Touchy", TouchySub, sync)
            generate!("fx_arm")
            generate!("fx_disarm")
            generate!("fx_foo_from_threads")
            throws!("TouchySubCpp::TouchySubCpp")
        },
        None,
        Some(make_checks(vec![make_string_finder(
            note.iter().map(ToString::to_string).collect(),
        )])),
        Some(quote! {
            use autocxx::subclass::prelude::*;
            use ffi::fx_Touchy_sync_methods;
            use std::sync::atomic::{AtomicU32, Ordering};

            #[autocxx::subclass::subclass(sync)]
            #[derive(Default)]
            pub struct TouchySub {
                calls: AtomicU32,
            }

            impl fx_Touchy_sync_methods for TouchySub {
                fn foo(&self) -> u32 {
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    7
                }
            }

            // SAFETY: returns the peer made with `peer_holder`.
            unsafe impl CppPeerConstructorSync<ffi::TouchySubCpp> for TouchySub {
                fn make_peer(
                    &mut self,
                    peer_holder: CppSubclassRustPeerHolderSync<Self>,
                ) -> cxx::UniquePtr<ffi::TouchySubCpp> {
                    self.try_make_peer(peer_holder)
                        .expect("the superclass constructor threw")
                }

                fn try_make_peer(
                    &mut self,
                    peer_holder: CppSubclassRustPeerHolderSync<Self>,
                ) -> Result<cxx::UniquePtr<ffi::TouchySubCpp>, autocxx::Exception> {
                    ffi::TouchySubCpp::new(peer_holder)
                }
            }
        }),
    );
}

/// Under the policy which makes every function unsafe, the traits' items are
/// unsafe too.
#[test]
fn test_sync_subclass_no_safety() {
    let hexathorpe = Token![#](Span::call_site());
    let directives = listener_directives(quote! { subclass!("fx_Listener", Shared, sync) });
    let unexpanded_rust = quote! {
        use autocxx::prelude::*;

        include_cpp!(
            #hexathorpe include "input.h"
            #directives
        );

        use autocxx::subclass::prelude::*;
        use ffi::{fx_Listener_sync_methods, fx_Listener_sync_supers};

        #hexathorpe [autocxx::subclass::subclass(sync)]
        pub struct Shared {}

        // SAFETY: returns the peer made with `peer_holder`.
        unsafe impl CppPeerConstructorSync<ffi::SharedCpp> for Shared {
            fn make_peer(
                &mut self,
                peer_holder: CppSubclassRustPeerHolderSync<Self>,
            ) -> cxx::UniquePtr<ffi::SharedCpp> {
                unsafe { ffi::SharedCpp::new(peer_holder) }
            }
        }

        impl fx_Listener_sync_methods for Shared {
            unsafe fn on_value(&self, v: u32) -> u32 {
                v
            }
            unsafe fn on_event(&self, _v: u32) {}
            unsafe fn scale(&self, v: u32) -> u32 {
                unsafe { fx_Listener_sync_supers::scale_super(self, v) + 1 }
            }
            unsafe fn offset(&self) -> u32 {
                unsafe { fx_Listener_sync_supers::offset_super(self) + 1 }
            }
        }

        fn main() {
            let shared = Shared::new_rust_owned(Shared { cpp_peer: Default::default() });
            assert_eq!(unsafe { shared.on_value(4) }, 4);
            let listener: &ffi::fx_Listener = (*shared).as_ref();
            assert_eq!(unsafe { ffi::fx_call_from_threads(listener, 2, 10) }, 20);
            // The superclass's own implementation, unsafe as the trait is.
            assert_eq!(unsafe { fx_Listener_sync_methods::scale(listener, 3) }, 7);
            unsafe { fx_Listener_sync_methods::on_event(listener, 1) };
        }
    };
    do_run_test_manual("", LISTENER, unexpanded_rust, None, None).expect("the test failed");
}

/// Under the policy which wraps references, a `sync` subclass's `_super`
/// helpers pass the peer as a wrapper.
#[test]
fn test_sync_subclass_references_wrapped() {
    if !rustversion::cfg!(nightly) {
        // "unsafe_references_wrapped" requires arbitrary_self_types, which
        // requires nightly.
        return;
    }
    let hdr = indoc! {"
        #include <cstdint>
        class fx_Gauge {
        public:
            fx_Gauge() {}
            virtual ~fx_Gauge() {}
            virtual uint32_t read() const { return 3u; }
            virtual uint32_t bump(uint32_t v) { return v + 1u; }
        };
        inline uint32_t fx_use(const fx_Gauge& g) {
            return g.read() + const_cast<fx_Gauge&>(g).bump(10u);
        }
    "};
    do_run_test(
        "",
        hdr,
        quote! {
            let gauge = MyGauge::new_rust_owned(MyGauge { cpp_peer: Default::default() });
            let sup: &ffi::fx_Gauge = (*gauge).as_ref();
            assert_eq!(ffi::fx_use(autocxx::CppRef::from_ptr(sup)), 3 + 100 + 11);
            // The superclass implements the `sync` traits as well.
            fn total<T: fx_Gauge_sync_methods + ?Sized>(gauge: &T) -> u32 {
                gauge.read() + gauge.bump(10)
            }
            assert_eq!(total(sup), 3 + 100 + 11);
            assert_eq!(total(&*gauge), 3 + 100 + 11);
        },
        quote! {
            generate!("fx_use")
            subclass!("fx_Gauge", MyGauge, sync)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            use ffi::{fx_Gauge_sync_methods, fx_Gauge_sync_supers};

            #[autocxx::subclass::subclass(sync)]
            pub struct MyGauge {}

            impl fx_Gauge_sync_methods for MyGauge {
                fn bump(&self, v: u32) -> u32 {
                    fx_Gauge_sync_supers::bump_super(self, v) + 100
                }
            }
        }),
        "unsafe_references_wrapped",
        Some(quote! {
            #![feature(arbitrary_self_types_pointers)]
        }),
    )
    .expect("the test failed");
}

/// Under the policy which wraps references, the `_super` helpers and the
/// superclass's own `sync` traits work from several threads at once, called
/// both by C++ and by Rust.
#[test]
fn test_sync_subclass_references_wrapped_across_threads() {
    if !rustversion::cfg!(nightly) {
        // "unsafe_references_wrapped" requires arbitrary_self_types, which
        // requires nightly.
        return;
    }
    let hdr = indoc! {"
        #include <atomic>
        #include <cstdint>
        #include <thread>
        #include <vector>
        class fx_Gauge {
        public:
            fx_Gauge() {}
            fx_Gauge(const fx_Gauge&) = delete;
            fx_Gauge& operator=(const fx_Gauge&) = delete;
            virtual ~fx_Gauge() {}
            virtual uint32_t read() const { return bumps.load(); }
            virtual uint32_t bump(uint32_t v) { return bumps.fetch_add(v) + v; }
        private:
            std::atomic<uint32_t> bumps{0u};
        };
        // Bumps `g` by one and reads it, `calls` times from each of
        // `threads` threads at once, then reads it again. A read which is
        // not a multiple of ten adds a million.
        inline uint32_t fx_bump_from_threads(const fx_Gauge& g, uint32_t threads, uint32_t calls) {
            fx_Gauge* target = const_cast<fx_Gauge*>(&g);
            std::atomic<uint32_t> odd(0u);
            std::vector<std::thread> workers;
            for (uint32_t t = 0u; t < threads; ++t) {
                workers.emplace_back([target, &odd, calls]() {
                    for (uint32_t i = 0u; i < calls; ++i) {
                        target->bump(1u);
                        if (target->read() % 10u != 0u) {
                            odd.fetch_add(1000000u);
                        }
                    }
                });
            }
            for (std::thread& w : workers) {
                w.join();
            }
            return odd.load() + g.read();
        }
    "};
    do_run_test(
        "",
        hdr,
        quote! {
            let gauge = MyGauge::new_rust_owned(MyGauge {
                bumps: AtomicU32::new(0),
                cpp_peer: Default::default(),
            });
            let sup: &ffi::fx_Gauge = (*gauge).as_ref();
            // C++'s calls reach `MyGauge`, whose `read` scales by ten.
            assert_eq!(ffi::fx_bump_from_threads(autocxx::CppRef::from_ptr(sup), 4, 100), 4000);
            // Through the superclass's own `sync` traits, from Rust threads.
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    let gauge = std::sync::Arc::clone(&gauge);
                    std::thread::spawn(move || {
                        let sup: &ffi::fx_Gauge = (*gauge).as_ref();
                        for _ in 0..100 {
                            fx_Gauge_sync_methods::bump(sup, 1);
                            assert_eq!(fx_Gauge_sync_methods::read(sup) % 10, 0);
                        }
                    })
                })
                .collect();
            for worker in workers {
                worker.join().expect("worker");
            }
            assert_eq!(fx_Gauge_sync_methods::read(sup), 8000);
            assert_eq!(gauge.bumps.load(Ordering::SeqCst), 800);
        },
        quote! {
            generate!("fx_bump_from_threads")
            subclass!("fx_Gauge", MyGauge, sync)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            use ffi::{fx_Gauge_sync_methods, fx_Gauge_sync_supers};
            use std::sync::atomic::{AtomicU32, Ordering};

            #[autocxx::subclass::subclass(sync)]
            pub struct MyGauge {
                bumps: AtomicU32,
            }

            impl fx_Gauge_sync_methods for MyGauge {
                fn read(&self) -> u32 {
                    fx_Gauge_sync_supers::read_super(self) * 10
                }
                fn bump(&self, v: u32) -> u32 {
                    self.bumps.fetch_add(1, Ordering::SeqCst);
                    fx_Gauge_sync_supers::bump_super(self, v)
                }
            }
        }),
        "unsafe_references_wrapped",
        Some(quote! {
            #![feature(arbitrary_self_types_pointers)]
        }),
    )
    .expect("the test failed");
}

fn expect_refusal(extra_rust: TokenStream, directive: TokenStream, expected: &[&str]) {
    run_test_expect_fail_with_errors_ex(
        "",
        LISTENER,
        quote! {},
        listener_directives(directive),
        Some(extra_rust),
        expected,
    );
}

/// A non-`const` virtual method on each kind of Rust type a superclass gets:
/// cxx's zero-sized opaque type for an abstract class and autocxx's wrapper
/// for a concrete one.
const RECEIVER_KINDS: &str = indoc! {"
    #include <cstdint>
    class fx_Abstract {
    public:
        fx_Abstract() {}
        virtual ~fx_Abstract() {}
        virtual uint32_t poke(uint32_t v) = 0;
        virtual uint32_t nudge(uint32_t v) { total += v; return total; }
    private:
        uint32_t total = 0u;
    };
    class fx_Concrete {
    public:
        fx_Concrete() {}
        virtual ~fx_Concrete() {}
        virtual uint32_t nudge(uint32_t v) { total += v * 2u; return total; }
    private:
        uint32_t total = 0u;
    };
"};

/// Calls each superclass's non-`const` methods, which write to the object,
/// through its own `sync` traits, whose `&self` the impl turns into a mutable
/// receiver.
fn receiver_kinds_main() -> TokenStream {
    quote! {
        let abs = SyncAbstract::new_rust_owned(SyncAbstract { cpp_peer: Default::default() });
        let sup: &ffi::fx_Abstract = (*abs).as_ref();
        assert_eq!(fx_Abstract_sync_methods::poke(sup, 1), 10);
        assert_eq!(fx_Abstract_sync_methods::nudge(sup, 1), 1);
        assert_eq!(fx_Abstract_sync_methods::nudge(sup, 4), 5);
        let conc = SyncConcrete::new_rust_owned(SyncConcrete { cpp_peer: Default::default() });
        let sup: &ffi::fx_Concrete = (*conc).as_ref();
        assert_eq!(fx_Concrete_sync_methods::nudge(sup, 1), 2);
        assert_eq!(fx_Concrete_sync_methods::nudge(sup, 4), 10);
    }
}

fn receiver_kinds_directives() -> TokenStream {
    quote! {
        subclass!("fx_Abstract", SyncAbstract, sync)
        subclass!("fx_Concrete", SyncConcrete, sync)
    }
}

fn receiver_kinds_rust() -> TokenStream {
    quote! {
        use autocxx::subclass::prelude::*;
        use ffi::{fx_Abstract_sync_methods, fx_Concrete_sync_methods};

        #[autocxx::subclass::subclass(sync)]
        pub struct SyncAbstract {}

        impl fx_Abstract_sync_methods for SyncAbstract {
            fn poke(&self, v: u32) -> u32 {
                v * 10
            }
        }

        #[autocxx::subclass::subclass(sync)]
        pub struct SyncConcrete {}

        impl fx_Concrete_sync_methods for SyncConcrete {}
    }
}

/// The checks for `test_sync_subclass_mutable_receivers_*`: no `&mut` spelled
/// as a cast of a shared reference, and both ways of reaching a writable
/// pointer present.
fn receiver_kinds_checks() -> CodeChecker {
    make_checks(vec![
        make_no_shared_to_unique_cast_checker(),
        make_string_finder(vec![
            "self . _hidden_contents . get () . cast :: < Self > ()".to_string(),
            ":: core :: ptr :: NonNull :: from (self) . as_ptr ()".to_string(),
        ]),
    ])
}

/// A superclass's own `sync` traits reach a non-`const` method from `&self`
/// through a pointer which may be written through, for each kind of
/// superclass type.
#[test]
fn test_sync_subclass_mutable_receivers_for_each_superclass_kind() {
    run_test_ex(
        "",
        RECEIVER_KINDS,
        receiver_kinds_main(),
        receiver_kinds_directives(),
        None,
        Some(receiver_kinds_checks()),
        Some(receiver_kinds_rust()),
    );
}

/// The same under the policy which wraps references, where the receiver is a
/// `CppMutRef`.
#[test]
fn test_sync_subclass_mutable_receivers_for_each_superclass_kind_references_wrapped() {
    if !rustversion::cfg!(nightly) {
        // "unsafe_references_wrapped" requires arbitrary_self_types, which
        // requires nightly.
        return;
    }
    do_run_test(
        "",
        RECEIVER_KINDS,
        receiver_kinds_main(),
        receiver_kinds_directives(),
        None,
        Some(receiver_kinds_checks()),
        Some(receiver_kinds_rust()),
        "unsafe_references_wrapped",
        Some(quote! {
            #![feature(arbitrary_self_types_pointers)]
        }),
    )
    .expect("the test failed");
}

/// `RECEIVER_KINDS` again with nested superclasses: the abstract one in a
/// class, the concrete one two classes deep in a namespace and built from an
/// argument. And C++ which calls them from threads of its own.
const NESTED_RECEIVER_KINDS: &str = indoc! {"
    #include <atomic>
    #include <cstdint>
    #include <memory>
    #include <thread>
    #include <vector>

    class fx_Panel {
    public:
        class Abstract {
        public:
            Abstract() {}
            virtual ~Abstract() {}
            virtual uint32_t poke(uint32_t v) = 0;
            virtual uint32_t nudge(uint32_t v) { return total.fetch_add(v) + v; }
        private:
            std::atomic<uint32_t> total{0u};
        };
    };

    namespace fx_sns {
    class Panel {
    public:
        class Group {
        public:
            class Concrete {
            public:
                explicit Concrete(uint32_t start) : total(start) {}
                virtual ~Concrete() {}
                virtual uint32_t nudge(uint32_t v) { return total.fetch_add(v * 2u) + v * 2u; }
                virtual uint32_t read() const { return total.load(); }
            private:
                std::atomic<uint32_t> total;
            };
        };
    };
    }

    // Calls `poke(1)` `calls` times from each of `threads` threads at once and
    // adds up what it returned.
    inline uint32_t fx_poke_from_threads(const fx_Panel::Abstract& a, uint32_t threads, uint32_t calls) {
        fx_Panel::Abstract* target = const_cast<fx_Panel::Abstract*>(&a);
        std::atomic<uint32_t> sum(0u);
        std::vector<std::thread> workers;
        for (uint32_t t = 0u; t < threads; ++t) {
            workers.emplace_back([target, &sum, calls]() {
                for (uint32_t i = 0u; i < calls; ++i) {
                    sum.fetch_add(target->poke(1u));
                }
            });
        }
        for (std::thread& w : workers) {
            w.join();
        }
        return sum.load();
    }

    // Calls `nudge(1)` `calls` times from each of `threads` threads at once,
    // then reads `c`.
    inline uint32_t fx_nudge_from_threads(const fx_sns::Panel::Group::Concrete& c, uint32_t threads, uint32_t calls) {
        fx_sns::Panel::Group::Concrete* target = const_cast<fx_sns::Panel::Group::Concrete*>(&c);
        std::vector<std::thread> workers;
        for (uint32_t t = 0u; t < threads; ++t) {
            workers.emplace_back([target, calls]() {
                for (uint32_t i = 0u; i < calls; ++i) {
                    target->nudge(1u);
                }
            });
        }
        for (std::thread& w : workers) {
            w.join();
        }
        return c.read();
    }

    // Pokes `a` once, then destroys it on a thread of its own.
    inline uint32_t fx_own_abstract(std::unique_ptr<fx_Panel::Abstract> a) {
        uint32_t poked = a->poke(2u);
        fx_Panel::Abstract* raw = a.release();
        std::thread([raw]() { delete raw; }).join();
        return poked;
    }

    // Nudges `c` once and reads it, then destroys it on a thread of its own.
    inline uint32_t fx_own_concrete(std::unique_ptr<fx_sns::Panel::Group::Concrete> c) {
        c->nudge(1u);
        uint32_t read = c->read();
        fx_sns::Panel::Group::Concrete* raw = c.release();
        std::thread([raw]() { delete raw; }).join();
        return read;
    }
"};

/// `references_wrapped` says that C++ functions take references as
/// `CppRef`s.
fn nested_receiver_kinds_main(references_wrapped: bool) -> TokenStream {
    let sup_arg = if references_wrapped {
        quote! { autocxx::CppRef::from_ptr(sup) }
    } else {
        quote! { sup }
    };
    quote! {
        let abs = SyncAbstract::new_rust_owned(SyncAbstract::new());
        let sup: &ffi::fx_Panel_Abstract = (*abs).as_ref();
        assert_eq!(ffi::fx_poke_from_threads(#sup_arg, 4, 50), 2000);
        assert_eq!(abs.pokes.load(Ordering::SeqCst), 200);
        assert_eq!(fx_Panel_Abstract_sync_methods::poke(sup, 1), 10);
        assert_eq!(fx_Panel_Abstract_sync_methods::nudge(sup, 1), 1);
        assert_eq!(fx_Panel_Abstract_sync_methods::nudge(sup, 4), 5);
        let conc = SyncConcrete::new_rust_owned(SyncConcrete {
            start: 5,
            cpp_peer: Default::default(),
        });
        let sup: &ffi::fx_sns::Panel_Group_Concrete = (*conc).as_ref();
        assert_eq!(ffi::fx_nudge_from_threads(#sup_arg, 4, 50), 406);
        assert_eq!(Panel_Group_Concrete_sync_methods::nudge(sup, 1), 407);
        assert_eq!(Panel_Group_Concrete_sync_methods::read(sup), 408);
        let owned = SyncAbstract::new_cpp_owned(SyncAbstract::new());
        assert_eq!(
            ffi::fx_own_abstract(SyncAbstract::as_fx_Panel_Abstract_unique_ptr(owned)),
            20
        );
        let owned = SyncConcrete::new_cpp_owned(SyncConcrete {
            start: 3,
            cpp_peer: Default::default(),
        });
        assert_eq!(
            ffi::fx_own_concrete(SyncConcrete::as_Panel_Group_Concrete_unique_ptr(owned)),
            6
        );
    }
}

fn nested_receiver_kinds_directives() -> TokenStream {
    quote! {
        generate!("fx_poke_from_threads")
        generate!("fx_nudge_from_threads")
        generate!("fx_own_abstract")
        generate!("fx_own_concrete")
        subclass!("fx_Panel::Abstract", SyncAbstract, sync)
        subclass!("fx_sns::Panel::Group::Concrete", SyncConcrete, sync)
    }
}

fn nested_receiver_kinds_rust() -> TokenStream {
    quote! {
        use autocxx::subclass::prelude::*;
        use ffi::fx_Panel_Abstract_sync_methods;
        use ffi::fx_sns::{Panel_Group_Concrete_sync_methods, Panel_Group_Concrete_sync_supers};
        use std::sync::atomic::{AtomicU32, Ordering};

        #[autocxx::subclass::subclass(sync)]
        pub struct SyncAbstract {
            pokes: AtomicU32,
        }

        impl SyncAbstract {
            fn new() -> Self {
                Self {
                    pokes: AtomicU32::new(0),
                    cpp_peer: Default::default(),
                }
            }
        }

        impl fx_Panel_Abstract_sync_methods for SyncAbstract {
            fn poke(&self, v: u32) -> u32 {
                self.pokes.fetch_add(1, Ordering::SeqCst);
                v * 10
            }
        }

        #[autocxx::subclass::subclass(sync)]
        pub struct SyncConcrete {
            start: u32,
        }

        impl Panel_Group_Concrete_sync_methods for SyncConcrete {
            fn read(&self) -> u32 {
                Panel_Group_Concrete_sync_supers::read_super(self) + 1
            }
        }

        // SAFETY: `make_peer` returns the peer it made with `peer_holder`.
        unsafe impl CppPeerConstructorSync<ffi::SyncConcreteCpp> for SyncConcrete {
            fn make_peer(
                &mut self,
                peer_holder: CppSubclassRustPeerHolderSync<Self>,
            ) -> cxx::UniquePtr<ffi::SyncConcreteCpp> {
                ffi::SyncConcreteCpp::new(peer_holder, self.start)
            }
        }
    }
}

/// `sync` subclasses of an abstract and a concrete nested superclass: C++
/// calls them from its threads, each superclass's own `sync` traits reach
/// their non-`const` methods, and C++ owns one of each and destroys it on
/// another thread.
#[test]
fn test_sync_subclass_of_nested_classes() {
    run_test_ex(
        "",
        NESTED_RECEIVER_KINDS,
        nested_receiver_kinds_main(false),
        nested_receiver_kinds_directives(),
        None,
        Some(receiver_kinds_checks()),
        Some(nested_receiver_kinds_rust()),
    );
}

/// The same under the policy which wraps references.
#[test]
fn test_sync_subclass_of_nested_classes_references_wrapped() {
    if !rustversion::cfg!(nightly) {
        // "unsafe_references_wrapped" requires arbitrary_self_types, which
        // requires nightly.
        return;
    }
    do_run_test(
        "",
        NESTED_RECEIVER_KINDS,
        nested_receiver_kinds_main(true),
        nested_receiver_kinds_directives(),
        None,
        Some(receiver_kinds_checks()),
        Some(nested_receiver_kinds_rust()),
        "unsafe_references_wrapped",
        Some(quote! {
            #![feature(arbitrary_self_types_pointers)]
        }),
    )
    .expect("the test failed");
}

/// A field which is not `Send` is refused where the subclass is declared,
/// naming the field's type.
#[test]
fn test_sync_subclass_with_an_rc_field_is_refused() {
    expect_refusal(
        quote! {
            use ffi::fx_Listener_sync_methods;
            #[autocxx::subclass::subclass(sync)]
            pub struct Holder {
                shared: std::rc::Rc<u32>,
            }
            impl fx_Listener_sync_methods for Holder {
                fn on_value(&self, v: u32) -> u32 {
                    v + *self.shared
                }
                fn on_event(&self, _v: u32) {}
            }
        },
        quote! { subclass!("fx_Listener", Holder, sync) },
        &["cannot be sent between threads safely", "Rc<u32>"],
    );
}

/// A field which is not `Sync` is refused where the subclass is declared,
/// naming the field's type.
#[test]
fn test_sync_subclass_with_a_cell_field_is_refused() {
    expect_refusal(
        quote! {
            use ffi::fx_Listener_sync_methods;
            #[autocxx::subclass::subclass(sync)]
            pub struct Holder {
                count: std::cell::Cell<u32>,
            }
            impl fx_Listener_sync_methods for Holder {
                fn on_value(&self, v: u32) -> u32 {
                    v + self.count.get()
                }
                fn on_event(&self, _v: u32) {}
            }
        },
        quote! { subclass!("fx_Listener", Holder, sync) },
        &["cannot be shared between threads safely", "Cell<u32>"],
    );
}

/// `make_peer` is handed the holder its peer keeps; an `Arc` taken from it,
/// or the ownership moved out of it, could outlive a C++-owned peer, so safe
/// code can do neither.
#[test]
fn test_sync_subclass_holder_refuses_safe_access() {
    let cases = [
        (
            quote! { drop(holder.get()) },
            "CppSubclassRustPeerHolderSync::<T>::get",
        ),
        (
            quote! { drop(holder.release_ownership()) },
            "CppSubclassRustPeerHolderSync::<T>::release_ownership",
        ),
        (
            quote! { drop(ffi::Holder_remove_ownership(&ffi::HolderHolder(holder))) },
            "Holder_remove_ownership",
        ),
    ];
    for (body, function) in cases {
        expect_refusal(
            quote! {
                use ffi::fx_Listener_sync_methods;
                #[autocxx::subclass::subclass(sync)]
                #[derive(Default)]
                pub struct Holder {}
                impl fx_Listener_sync_methods for Holder {
                    fn on_value(&self, v: u32) -> u32 {
                        v
                    }
                    fn on_event(&self, _v: u32) {}
                }
                pub fn keep(holder: autocxx::subclass::CppSubclassRustPeerHolderSync<Holder>) {
                    #body;
                }
            },
            quote! { subclass!("fx_Listener", Holder, sync) },
            &["is unsafe and requires unsafe", function],
        );
    }
}

/// The attribute says `sync` and the directive does not.
#[test]
fn test_sync_subclass_attribute_without_directive_is_refused() {
    expect_refusal(
        quote! {
            #[autocxx::subclass::subclass(sync)]
            pub struct Holder {}
        },
        quote! { subclass!("fx_Listener", Holder) },
        &[
            "SubclassSyncMismatch",
            "declared sync in one place and not in another",
        ],
    );
}

/// The directive says `sync` and the attribute does not.
#[test]
fn test_sync_subclass_directive_without_attribute_is_refused() {
    expect_refusal(
        quote! {
            #[autocxx::subclass::subclass]
            pub struct Holder {}
        },
        quote! { subclass!("fx_Listener", Holder, sync) },
        &[
            "SubclassSyncMismatch",
            "declared sync in one place and not in another",
        ],
    );
}

/// The same disagreement, where no attribute is there to compare: the
/// subclass implements the plain traits by hand and the directive says
/// `sync`. The generated code names the problem.
#[test]
fn test_sync_subclass_directive_with_a_plain_implementation_is_refused() {
    expect_refusal(
        quote! {
            use autocxx::subclass::{CppSubclass, CppSubclassCppPeerHolder};
            pub struct Holder {
                cpp_peer: CppSubclassCppPeerHolder<ffi::HolderCpp>,
            }
            impl CppSubclass<ffi::HolderCpp> for Holder {
                fn peer_holder(&self) -> &CppSubclassCppPeerHolder<ffi::HolderCpp> {
                    &self.cpp_peer
                }
                fn peer_holder_mut(&mut self) -> &mut CppSubclassCppPeerHolder<ffi::HolderCpp> {
                    &mut self.cpp_peer
                }
            }
        },
        quote! { subclass!("fx_Listener", Holder, sync) },
        &[
            "the trait `CppSubclassSync<HolderCpp>` is not implemented for `Holder`",
            "mark the struct `#[subclass(sync)]` as well",
        ],
    );
}

/// And the reverse: the subclass implements the `sync` traits by hand and the
/// directive does not say `sync`.
#[test]
fn test_sync_subclass_plain_directive_with_a_sync_implementation_is_refused() {
    expect_refusal(
        quote! {
            use autocxx::subclass::{
                CppPeerConstructorSync, CppSubclassCppPeerHolderSync,
                CppSubclassRustPeerHolderSync, CppSubclassSync,
            };
            pub struct Holder {
                cpp_peer: CppSubclassCppPeerHolderSync<ffi::HolderCpp>,
            }
            // SAFETY: returns the peer made with `peer_holder`.
            unsafe impl CppPeerConstructorSync<ffi::HolderCpp> for Holder {
                fn make_peer(
                    &mut self,
                    _peer_holder: CppSubclassRustPeerHolderSync<Self>,
                ) -> cxx::UniquePtr<ffi::HolderCpp> {
                    cxx::UniquePtr::null()
                }
            }
            // SAFETY: both return the `cpp_peer` field.
            unsafe impl CppSubclassSync<ffi::HolderCpp> for Holder {
                fn peer_holder(&self) -> &CppSubclassCppPeerHolderSync<ffi::HolderCpp> {
                    &self.cpp_peer
                }
                fn peer_holder_mut(&mut self) -> &mut CppSubclassCppPeerHolderSync<ffi::HolderCpp> {
                    &mut self.cpp_peer
                }
            }
        },
        quote! { subclass!("fx_Listener", Holder) },
        &["does not declare the subclass whose C++ peer is `HolderCpp` `sync`"],
    );
}
