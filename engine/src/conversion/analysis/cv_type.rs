// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The `const` and `volatile` C++ wrote at each level of a type.
//!
//! Rust has no spelling for either qualifier on a value and none at all for
//! `volatile`, so the converted type cannot carry them. [`CvType`] is built
//! by the type converter in the same walk which peels bindgen's markers off
//! a type, one node for each level it converts, and travels beside the
//! converted type on its `Annotated`.
//!
//! A type rebuilt from one converted before, such as an alias's target or a
//! reference made to an already converted referent, has only the levels and
//! qualifiers that conversion recorded: the rest of its markers are gone.

use super::cv_policy::{self, CvPosition, CvShape, Decision, Object, RustForm};
use super::type_converter::UnwrittenVolatile;

/// The qualifiers on one level of a type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Cv {
    pub is_const: bool,
    pub is_volatile: bool,
    /// `__restrict` and an address space, which bindgen's markers never
    /// carry: only a type read from clang's text has them.
    pub is_restrict: bool,
    pub address_space: Option<u32>,
}

/// What one level of a type is, as far as a qualifier beneath it goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    /// A named type, or a level nothing is read beneath.
    #[default]
    Value,
    Pointer,
    LvalueReference,
    RvalueReference,
    /// An array, whose node is `const` where its element is.
    Array,
}

impl Level {
    const fn is_indirection(self) -> bool {
        matches!(
            self,
            Self::Pointer | Self::LvalueReference | Self::RvalueReference
        )
    }
}

/// The qualifiers of a type, level by level: its own, then those of what it
/// points or refers to or holds as an element, and so on down.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CvType {
    level: Level,
    cv: Cv,
    /// A `volatile` somewhere beneath this level's pointee whose level a
    /// typedef's analysis did not keep. See
    /// [`Self::with_volatile_lost_to_an_alias`].
    buried_volatile: bool,
    inner: Option<Box<Self>>,
}

impl CvType {
    /// Makes this node another kind of indirection, keeping its qualifiers and
    /// what is beneath it.
    pub const fn set_level(&mut self, level: Level) {
        self.level = level;
    }

    /// A level with nothing beneath it, as yet unqualified.
    pub const fn value() -> Self {
        Self {
            level: Level::Value,
            cv: Cv {
                is_const: false,
                is_volatile: false,
                is_restrict: false,
                address_space: None,
            },
            buried_volatile: false,
            inner: None,
        }
    }

    /// A pointer or reference to `inner`, whose pointee is `volatile` where
    /// bindgen's marker said so.
    ///
    /// The marker is what decides: the pointee's own node is converted from
    /// beneath it, where the qualifier has already been peeled.
    pub fn indirection(level: Level, inner: Self, pointee_is_volatile: bool) -> Self {
        let mut inner = inner;
        inner.cv.is_volatile = pointee_is_volatile;
        Self {
            level,
            cv: Cv::default(),
            buried_volatile: false,
            inner: Some(Box::new(inner)),
        }
    }

    /// An array of `element`, `const` where the table says its element's
    /// `const` qualifies it.
    pub fn array(element: Self) -> Self {
        let is_const = cv_policy::decide(
            CvPosition::ArrayElement,
            CvShape::new(element.is_const(), false, Object::Any),
        ) == Decision::Bind(RustForm::QualifiesArray);
        Self {
            level: Level::Array,
            cv: Cv {
                is_const,
                is_volatile: false,
                is_restrict: false,
                address_space: None,
            },
            buried_volatile: false,
            inner: Some(Box::new(element)),
        }
    }

    /// This level, qualified `const`.
    #[must_use]
    pub const fn marked_const(mut self) -> Self {
        self.cv.is_const = true;
        self
    }

    /// This level, qualified `volatile`.
    #[must_use]
    pub const fn marked_volatile(mut self) -> Self {
        self.cv.is_volatile = true;
        self
    }

    /// Says whether this level's pointee is `volatile`, replacing what was
    /// known of it.
    #[must_use]
    pub fn with_volatile_pointee(mut self, is_volatile: bool) -> Self {
        self.inner_mut().cv.is_volatile = is_volatile;
        self
    }

    /// Adds back the `volatile` a typedef remembered for this, its target.
    /// Never clears one already known.
    #[must_use]
    pub fn with_volatile_lost_to_an_alias(mut self, lost: UnwrittenVolatile) -> Self {
        match lost {
            UnwrittenVolatile::Nowhere => {}
            UnwrittenVolatile::Pointee => self.inner_mut().cv.is_volatile = true,
            UnwrittenVolatile::Deeper => self.buried_volatile = true,
        }
        self
    }

    fn inner_mut(&mut self) -> &mut Self {
        self.inner.get_or_insert_with(|| Box::new(Self::value()))
    }

    /// What this level points or refers to, or holds as an element.
    fn inner(&self) -> Option<&Self> {
        self.inner.as_deref()
    }

    /// Whether C++ qualified this type `const` in its own right: `const int
    /// m`, `T* const p`. For an lvalue reference, whether its referent is,
    /// a reference having no qualifier of its own.
    #[must_use]
    pub fn is_const(&self) -> bool {
        self.cv.is_const
            || (self.level == Level::LvalueReference && self.inner().is_some_and(Self::is_const))
    }

    /// Whether this is a pointer or reference whose pointee C++ qualified
    /// `volatile`.
    #[must_use]
    pub fn has_volatile_pointee(&self) -> bool {
        self.level.is_indirection() && self.inner().is_some_and(|inner| inner.cv.is_volatile)
    }

    /// Any `volatile` further in than [`Self::has_volatile_pointee`] reports,
    /// along pointers and references: an array or a named type ends the walk.
    #[must_use]
    pub fn unwritten_volatile(&self) -> UnwrittenVolatile {
        if self.has_buried_volatile() {
            UnwrittenVolatile::Deeper
        } else {
            UnwrittenVolatile::Nowhere
        }
    }

    /// Every `volatile` beneath this level, along pointers and references,
    /// which the converted type does not show, for a typedef to remember on
    /// behalf of its uses.
    #[must_use]
    pub fn volatile_lost_to_an_alias(&self) -> UnwrittenVolatile {
        if self.has_volatile_pointee() {
            UnwrittenVolatile::Pointee
        } else {
            self.unwritten_volatile()
        }
    }

    fn has_buried_volatile(&self) -> bool {
        self.buried_volatile
            || (self.level.is_indirection()
                && self.inner().is_some_and(|inner| {
                    inner.volatile_lost_to_an_alias() != UnwrittenVolatile::Nowhere
                }))
    }
}
