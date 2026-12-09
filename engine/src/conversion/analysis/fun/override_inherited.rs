// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What became of each `override_inherited!` directive naming a class some
//! `subclass!` directive names.

use autocxx_parser::IncludeCppConfig;
use indexmap::map::IndexMap as HashMap;

use crate::conversion::convert_error::ConvertErrorFromCpp;
use crate::types::QualifiedName;

/// One `override_inherited!` directive and what function analysis found for
/// the method it names.
struct Request {
    /// The superclass as the directive spells it.
    written: String,
    method: String,
    /// Whether some declaration of the method got an override.
    granted: bool,
    /// Why one declaration of the method cannot be overridden, for a reason
    /// which holds for the whole name: where it is declared, or how the
    /// superclass reaches it.
    refused: Option<ConvertErrorFromCpp>,
    /// Why one declaration cannot be overridden, for a reason of its own
    /// signature, which leaves it to C++ as it would one the superclass
    /// declares.
    left_to_cpp: Option<ConvertErrorFromCpp>,
}

/// What C++ name lookup in the superclass finds for a method no declaration
/// of which reached [`Requests::grant`] or a refusal.
pub enum Unanswered {
    Nothing,
    Ambiguous,
    /// Declared by the superclass itself.
    Own,
    /// Declared by this base, whose declarations of the name are all pure
    /// virtual: those are overridden without the directive.
    OnlyPure(QualifiedName),
    /// Declared by this base, not as a virtual method.
    NotVirtual(QualifiedName),
}

/// The `override_inherited!` directives naming a subclassed class, by that
/// class.
pub struct Requests {
    by_superclass: HashMap<QualifiedName, Vec<Request>>,
}

impl Requests {
    /// The directives naming one of `superclasses`. One naming another class
    /// is refused where no subclass of it is found, see
    /// [`crate::conversion`].
    #[must_use]
    pub fn new(config: &IncludeCppConfig, superclasses: &[QualifiedName]) -> Self {
        let mut by_superclass: HashMap<QualifiedName, Vec<Request>> = HashMap::new();
        for (written, method) in config.override_inherited_requests() {
            let superclass = QualifiedName::new_from_cpp_name(written);
            if superclasses.contains(&superclass) {
                by_superclass.entry(superclass).or_default().push(Request {
                    written: written.to_string(),
                    method: method.to_string(),
                    granted: false,
                    refused: None,
                    left_to_cpp: None,
                });
            }
        }
        Self { by_superclass }
    }

    fn request_mut(&mut self, superclass: &QualifiedName, method: &str) -> Option<&mut Request> {
        self.by_superclass
            .get_mut(superclass)?
            .iter_mut()
            .find(|request| request.method == method)
    }

    #[must_use]
    pub fn is_requested(&self, superclass: &QualifiedName, method: &str) -> bool {
        self.by_superclass
            .get(superclass)
            .is_some_and(|requests| requests.iter().any(|request| request.method == method))
    }

    pub fn grant(&mut self, superclass: &QualifiedName, method: &str) {
        if let Some(request) = self.request_mut(superclass, method) {
            request.granted = true;
        }
    }

    /// Record a reason which refuses the directive.
    pub fn refuse(&mut self, superclass: &QualifiedName, method: &str, err: ConvertErrorFromCpp) {
        if let Some(request) = self.request_mut(superclass, method) {
            request.refused.get_or_insert(err);
        }
    }

    /// Record a declaration left to C++, which refuses the directive only
    /// where no other declaration of the name is overridden.
    pub fn leave_to_cpp(
        &mut self,
        superclass: &QualifiedName,
        method: &str,
        err: ConvertErrorFromCpp,
    ) {
        if let Some(request) = self.request_mut(superclass, method) {
            request.left_to_cpp.get_or_insert(err);
        }
    }

    /// The first directive naming each superclass which cannot be obeyed,
    /// and why. `unanswered` says what C++ name lookup in a superclass finds
    /// for a method nothing was recorded about.
    #[must_use]
    pub fn refusals(
        self,
        unanswered: impl Fn(&QualifiedName, &str) -> Unanswered,
    ) -> HashMap<QualifiedName, ConvertErrorFromCpp> {
        let mut refusals = HashMap::new();
        for (superclass, requests) in self.by_superclass {
            let refusal = requests.into_iter().find_map(|request| {
                let reason = match (request.refused, request.granted, request.left_to_cpp) {
                    (Some(reason), _, _) | (None, false, Some(reason)) => reason,
                    (None, true, _) => return None,
                    (None, false, None) => match unanswered(&superclass, &request.method) {
                        Unanswered::Nothing => {
                            ConvertErrorFromCpp::OverrideInheritedNotFound(superclass.to_cpp_name())
                        }
                        Unanswered::Ambiguous => ConvertErrorFromCpp::OverrideInheritedAmbiguous,
                        Unanswered::Own => ConvertErrorFromCpp::OverrideInheritedOwnMethod(
                            superclass.to_cpp_name(),
                        ),
                        Unanswered::OnlyPure(base) => {
                            ConvertErrorFromCpp::OverrideInheritedOnlyPure(base.to_cpp_name())
                        }
                        Unanswered::NotVirtual(base) => {
                            ConvertErrorFromCpp::OverrideInheritedNotVirtual(base.to_cpp_name())
                        }
                    },
                };
                Some(ConvertErrorFromCpp::OverrideInheritedRefused {
                    superclass: request.written,
                    method: request.method,
                    reason: Box::new(reason),
                })
            });
            if let Some(refusal) = refusal {
                refusals.insert(superclass, refusal);
            }
        }
        refusals
    }
}
