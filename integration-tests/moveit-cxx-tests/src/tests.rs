// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//      http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use autocxx::moveit;
use autocxx::moveit::moveit;
use autocxx::moveit::Emplace;
use cxx::UniquePtr;

#[cxx::bridge]
mod ffi {
    #[derive(Debug)]
    enum Status {
        Unallocated,
        Allocated,
        Initialized,
        Destructed,
        Deallocated,
        DeallocatedUninitialized,
    }

    unsafe extern "C++" {
        include!("cxx_support_test_cpp.h");
        type Foo = super::bindgenish::Foo;
        fn foo_create_uninitialized() -> *mut Foo;
        unsafe fn foo_free_uninitialized(ptr: *mut Foo);
        unsafe fn foo_constructor(_this: *mut Foo);
        unsafe fn foo_destructor(_this: *mut Foo);
        unsafe fn foo_move(_this: *mut Foo, src: *mut Foo);

        type Bar = super::bindgenish::Bar;
        fn bar_create_uninitialized() -> *mut Bar;
        unsafe fn bar_free_uninitialized(ptr: *mut Bar);
        unsafe fn bar_constructor(_this: *mut Bar);
        unsafe fn bar_destructor(_this: *mut Bar);
        unsafe fn bar_move(_this: *mut Bar, src: *mut Bar);

        fn GetA(self: &Foo) -> bool;
        fn Modify(self: Pin<&mut Foo>);

        fn ResetStatus();
        fn GetStatus() -> Status;
        fn GetFooAllocationSize() -> usize;
        fn GetDestructions() -> usize;
    }
    // Ensures that cxx creates bindings for UniquePtr<Foo>
    // even though that isn't used in any of the above APIs.
    impl UniquePtr<Foo> {}
    impl UniquePtr<Bar> {}
}

mod bindgenish {
    use std::marker::PhantomData;
    use std::marker::PhantomPinned;
    use std::mem::MaybeUninit;
    use std::pin::Pin;

    use cxx::kind::Opaque;
    use cxx::type_id;
    use cxx::ExternType;

    use autocxx::moveit;
    use autocxx::moveit::MakeCppStorage;
    use autocxx::moveit::MoveNew;
    use autocxx::moveit::New;

    #[repr(C)]
    pub struct Foo {
        // opaque
        _pin: PhantomData<PhantomPinned>,
        _data: [u32; 4],
    }

    unsafe impl ExternType for Foo {
        type Id = type_id!("Foo");
        type Kind = Opaque;
    }

    unsafe impl MakeCppStorage for Foo {
        unsafe fn allocate_uninitialized_cpp_storage() -> *mut Self {
            super::ffi::foo_create_uninitialized()
        }

        unsafe fn free_uninitialized_cpp_storage(ptr: *mut Self) {
            super::ffi::foo_free_uninitialized(ptr);
        }
    }

    impl Foo {
        pub fn new() -> impl New<Output = Self> {
            unsafe {
                moveit::new::by_raw(|space| {
                    let space = Pin::into_inner_unchecked(space).as_mut_ptr();
                    super::ffi::foo_constructor(space)
                })
            }
        }
    }

    unsafe impl MoveNew for Foo {
        unsafe fn move_new(mut src: Pin<moveit::MoveRef<Self>>, this: Pin<&mut MaybeUninit<Self>>) {
            let src: &mut _ = Pin::into_inner_unchecked(src.as_mut());
            let this = Pin::into_inner_unchecked(this).as_mut_ptr();
            super::ffi::foo_move(this, src);
        }
    }

    impl Drop for Foo {
        fn drop(&mut self) {
            unsafe { super::ffi::foo_destructor(self) };
        }
    }

    #[repr(C)]
    pub struct Bar {
        // opaque
        _pin: PhantomData<PhantomPinned>,
        _data: [u32; 4],
    }

    unsafe impl ExternType for Bar {
        type Id = type_id!("Bar");
        type Kind = Opaque;
    }

    unsafe impl MakeCppStorage for Bar {
        unsafe fn allocate_uninitialized_cpp_storage() -> *mut Self {
            super::ffi::bar_create_uninitialized()
        }

        unsafe fn free_uninitialized_cpp_storage(ptr: *mut Self) {
            super::ffi::bar_free_uninitialized(ptr);
        }
    }

    impl Bar {
        pub fn new() -> impl New<Output = Self> {
            unsafe {
                moveit::new::by_raw(|space| {
                    let space = Pin::into_inner_unchecked(space).as_mut_ptr();
                    super::ffi::bar_constructor(space)
                })
            }
        }
    }

    unsafe impl MoveNew for Bar {
        unsafe fn move_new(mut src: Pin<moveit::MoveRef<Self>>, this: Pin<&mut MaybeUninit<Self>>) {
            let src: &mut _ = Pin::into_inner_unchecked(src.as_mut());
            let this = Pin::into_inner_unchecked(this).as_mut_ptr();
            super::ffi::bar_move(this, src);
        }
    }

    impl Drop for Bar {
        fn drop(&mut self) {
            unsafe { super::ffi::bar_destructor(self) };
        }
    }
}

/// Queries C++ to find the current state of object lifetimes.
/// Its main purpose is actually to sneakily enforce a mutex such that
/// tests do not run in parallel and corrupt that state.
struct StatusChecker<'a> {
    _guard: MutexGuard<'a, ()>,
}

impl<'a> StatusChecker<'a> {
    fn new() -> Self {
        static MUTEX: Mutex<()> = Mutex::new(());
        let guard = MUTEX.lock().unwrap_or_else(PoisonError::into_inner);
        ffi::ResetStatus();
        Self { _guard: guard }
    }

    fn assert_status(&self, expected: ffi::Status) {
        assert_eq!(ffi::GetStatus(), expected);
    }
}

#[test]
fn test_stack_emplacement() {
    let status_checker = StatusChecker::new();
    {
        status_checker.assert_status(ffi::Status::Unallocated);
        moveit!(let mut bar = bindgenish::Bar::new());
        status_checker.assert_status(ffi::Status::Initialized);
        drop(bar);
    }
    status_checker.assert_status(ffi::Status::Destructed);
}

#[test]
fn test_stack_emplacement_complex() {
    let status_checker = StatusChecker::new();
    {
        status_checker.assert_status(ffi::Status::Unallocated);
        moveit!(let mut foo = bindgenish::Foo::new());
        status_checker.assert_status(ffi::Status::Initialized);
        assert!(!foo.GetA());
        foo.as_mut().Modify();
        assert!(foo.GetA());
    }
    status_checker.assert_status(ffi::Status::Destructed);
}

#[test]
fn test_box_emplacement() {
    let status_checker = StatusChecker::new();
    status_checker.assert_status(ffi::Status::Unallocated);
    {
        let bar = Box::emplace(bindgenish::Bar::new());
        status_checker.assert_status(ffi::Status::Initialized);
        drop(bar);
    }
    status_checker.assert_status(ffi::Status::Destructed);
}

#[test]
fn test_box_emplacement_complex() {
    let status_checker = StatusChecker::new();
    status_checker.assert_status(ffi::Status::Unallocated);
    {
        let mut foo = Box::emplace(bindgenish::Foo::new());
        status_checker.assert_status(ffi::Status::Initialized);
        assert!(!foo.GetA());
        foo.as_mut().Modify();
        assert!(foo.GetA());
    }
    status_checker.assert_status(ffi::Status::Destructed);
}

#[test]
fn test_unique_ptr_emplacement() {
    let status_checker = StatusChecker::new();
    status_checker.assert_status(ffi::Status::Unallocated);
    {
        let bar = UniquePtr::emplace(bindgenish::Bar::new());
        status_checker.assert_status(ffi::Status::Initialized);
        drop(bar);
    }
    // We have no custom operator delete so the last status
    // we record is merely 'destructed'
    status_checker.assert_status(ffi::Status::Destructed);
}

#[test]
fn test_unique_ptr_emplacement_complex() {
    let status_checker = StatusChecker::new();
    status_checker.assert_status(ffi::Status::Unallocated);
    {
        let mut foo = UniquePtr::emplace(bindgenish::Foo::new());
        status_checker.assert_status(ffi::Status::Initialized);
        assert!(!foo.GetA());
        foo.pin_mut().Modify();
        assert!(foo.GetA());
    }
    status_checker.assert_status(ffi::Status::Deallocated);
}

#[test]
fn test_move_from_up() {
    let status_checker = StatusChecker::new();
    status_checker.assert_status(ffi::Status::Unallocated);
    let bar = UniquePtr::emplace(bindgenish::Bar::new());
    status_checker.assert_status(ffi::Status::Initialized);
    moveit!(let bar2 = moveit::new::mov(bar));
    // No custom operator::delete for this type
    status_checker.assert_status(ffi::Status::DeallocatedUninitialized);
    drop(bar2);
    status_checker.assert_status(ffi::Status::Destructed);
}

#[test]
fn test_move_from_up_complex() {
    let status_checker = StatusChecker::new();
    status_checker.assert_status(ffi::Status::Unallocated);
    let mut foo = UniquePtr::emplace(bindgenish::Foo::new());
    status_checker.assert_status(ffi::Status::Initialized);
    assert!(!foo.GetA());
    foo.pin_mut().Modify();
    assert!(foo.GetA());
    moveit!(let mut foo2 = moveit::new::mov(foo));
    // If this line determines the status to be DeallocatedUninitialized,
    // we've failed to call the overridden operator delete
    status_checker.assert_status(ffi::Status::Deallocated);
    assert!(foo2.GetA());
    drop(foo2);
    status_checker.assert_status(ffi::Status::Destructed);
}

#[test]
fn test_unique_ptr_storage_is_the_size_of_the_type() {
    let status_checker = StatusChecker::new();
    let foo = UniquePtr::emplace(bindgenish::Foo::new());
    status_checker.assert_status(ffi::Status::Initialized);
    assert_eq!(
        ffi::GetFooAllocationSize(),
        std::mem::size_of::<bindgenish::Foo>()
    );
    drop(foo);
}

#[test]
fn test_unique_ptr_emplacement_frees_storage_when_construction_panics() {
    let status_checker = StatusChecker::new();
    status_checker.assert_status(ffi::Status::Unallocated);
    let outcome = std::panic::catch_unwind(|| {
        // SAFETY: the closure panics rather than returning, so it never
        // hands back storage it left uninitialized.
        let new = unsafe {
            moveit::new::by_raw::<bindgenish::Bar, _>(|_| panic!("the constructor panicked"))
        };
        UniquePtr::emplace(new)
    });
    assert!(outcome.is_err());
    status_checker.assert_status(ffi::Status::DeallocatedUninitialized);
}

#[test]
fn test_moving_out_of_a_unique_ptr_destroys_each_object_once() {
    let status_checker = StatusChecker::new();
    let foo = UniquePtr::emplace(bindgenish::Foo::new());
    let bar = UniquePtr::emplace(bindgenish::Bar::new());
    moveit! {
        let foo2 = moveit::new::mov(foo);
        let bar2 = moveit::new::mov(bar);
    }
    assert_eq!(ffi::GetDestructions(), 2, "the two moved-from objects");
    drop(foo2);
    drop(bar2);
    assert_eq!(ffi::GetDestructions(), 4, "and the two moved-to ones");
    status_checker.assert_status(ffi::Status::Destructed);
}
