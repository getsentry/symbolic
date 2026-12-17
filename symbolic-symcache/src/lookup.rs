use std::fmt;

use symbolic_common::{Language, Name, NameMangling};
use symbolic_debuginfo::ValueBits;

use crate::SymCache;

pub use symbolic_debuginfo::{
    PrimitiveTypeEncoding, Qualifiers, Size, VariableKind, VariableLocation, VariableLocationInfo,
};

/// A source File included in the SymCache.
#[derive(Debug, Clone)]
pub struct File<'data> {
    /// The optional compilation directory prefix.
    pub(crate) comp_dir: Option<&'data str>,
    /// The optional directory prefix.
    pub(crate) directory: Option<&'data str>,
    /// The file path.
    pub(crate) name: &'data str,
    /// The base name on the source server (version 9+).
    ///
    /// This only exists if the symcache was created from a debug file containing
    /// source server information.
    pub(crate) srcsrv_name: Option<&'data str>,
    /// The path to the file on the source server (version 9+).
    ///
    /// This only exists if the symcache was created from a debug file containing
    /// source server information.
    pub(crate) srcsrv_dir: Option<&'data str>,
    /// The optional VCS revision (e.g., Perforce changelist, git commit hash) (version 9+).
    ///
    /// This only exists if the symcache was created from a debug file containing
    /// source server information.
    pub(crate) srcsrv_revision: Option<&'data str>,
}

impl File<'_> {
    /// Returns this file's full path.
    pub fn full_path(&self) -> String {
        let comp_dir = self.comp_dir.unwrap_or_default();
        let directory = self.directory.unwrap_or_default();

        let prefix = symbolic_common::join_path(comp_dir, directory);
        let full_path = symbolic_common::join_path(&prefix, self.name);
        symbolic_common::clean_path(&full_path).into_owned()
    }

    /// Returns this file's full path on the source server (version 9+).
    ///
    /// This only exists if the symcache was created from a debug file containing
    /// source server information.
    pub fn full_srcsrv_path(&self) -> Option<String> {
        let path =
            symbolic_common::join_path(self.srcsrv_dir.unwrap_or_default(), self.srcsrv_name?);
        Some(symbolic_common::clean_path(&path).into_owned())
    }

    /// Returns the VCS revision of this file, if available (version 9+).
    ///
    /// This only exists if the symcache was created from a debug file containing
    /// source server information.
    pub fn srcsrv_revision(&self) -> Option<&str> {
        self.srcsrv_revision
    }
}

/// A Function definition as included in the SymCache.
#[derive(Clone, Debug)]
pub struct Function<'data> {
    pub(crate) name: &'data str,
    pub(crate) entry_pc: u32,
    pub(crate) language: Language,
}

impl<'data> Function<'data> {
    /// The possibly mangled name/symbol of this function.
    pub fn name(&self) -> &'data str {
        self.name
    }

    /// The possibly mangled name/symbol of this function, suitable for demangling.
    pub fn name_for_demangling(&self) -> Name<'data> {
        Name::new(self.name, NameMangling::Unknown, self.language)
    }

    /// The entry pc of the function.
    pub fn entry_pc(&self) -> u32 {
        self.entry_pc
    }

    /// The language the function is written in.
    pub fn language(&self) -> Language {
        self.language
    }
}

impl Default for Function<'_> {
    fn default() -> Self {
        Self {
            name: "?",
            entry_pc: u32::MAX,
            language: Language::Unknown,
        }
    }
}

/// A type referenced in the SymCache.
#[derive(Copy, Clone, Debug)]
pub struct TypeId(pub(crate) u32);

/// A type in the SymCache.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Type<'data> {
    /// `void`.
    Void,
    /// A primitive type.
    Primitive(PrimitiveType<'data>),
    /// A pointer type.
    Pointer(PointerType),
    /// A type that is defined in the terms of another type.
    TypeDef(TypeDefType<'data>),
    /// A structure type.
    StructureType(StructureType<'data>),
    /// A type with qualifiers, such as `const`, applied to it.
    Qualified(QualifiedType),
}

impl<'data> From<PrimitiveType<'data>> for Type<'data> {
    fn from(value: PrimitiveType<'data>) -> Self {
        Self::Primitive(value)
    }
}

impl<'data> From<PointerType> for Type<'data> {
    fn from(value: PointerType) -> Self {
        Self::Pointer(value)
    }
}

impl<'data> From<TypeDefType<'data>> for Type<'data> {
    fn from(value: TypeDefType<'data>) -> Self {
        Self::TypeDef(value)
    }
}

impl<'data> From<StructureType<'data>> for Type<'data> {
    fn from(value: StructureType<'data>) -> Self {
        Self::StructureType(value)
    }
}

impl<'data> From<QualifiedType> for Type<'data> {
    fn from(value: QualifiedType) -> Self {
        Self::Qualified(value)
    }
}

/// A primitive type contained in the SymCache.
#[derive(Clone, Debug)]
pub struct PrimitiveType<'data> {
    pub(crate) name: Option<&'data str>,
    pub(crate) size: Size,
    pub(crate) value_bits: Option<ValueBits>,
    pub(crate) encoding: Option<PrimitiveTypeEncoding>,
}

impl<'data> PrimitiveType<'data> {
    /// The name of this primitive type.
    ///
    /// For example: `int`.
    pub fn name(&self) -> Option<&'data str> {
        self.name
    }

    /// The size of this primitive type in memory.
    pub fn size(&self) -> Size {
        self.size
    }

    /// The meaningful value range within this primitive's storage.
    pub fn value_bits(&self) -> Option<ValueBits> {
        self.value_bits
    }

    /// The encoding of this primitive type.
    pub fn encoding(&self) -> Option<PrimitiveTypeEncoding> {
        self.encoding
    }
}

/// A pointer type contained in the SymCache.
#[derive(Clone, Debug)]
pub struct PointerType {
    pub(crate) size: Size,
    pub(crate) pointee: TypeId,
}

impl PointerType {
    /// The size of this pointer type in bytes.
    pub fn size(&self) -> Size {
        self.size
    }

    /// The referenced type.
    ///
    /// If the pointer references a type that could not be resolved, [`SymCache::lookup_type`]
    /// returns `None` for this [`TypeId`].
    pub fn pointee(&self) -> TypeId {
        self.pointee
    }
}

/// A `typedef` contained in the SymCache.
#[derive(Clone, Debug)]
pub struct TypeDefType<'data> {
    pub(crate) name: &'data str,
    pub(crate) ty: TypeId,
}

impl<'data> TypeDefType<'data> {
    /// The name of this `typedef`.
    pub fn name(&self) -> &'data str {
        self.name
    }

    /// The linked type.
    ///
    /// This is a [`Type::Void`] if the debug information provides no underlying type
    /// reference, for example an alias to `void` or a type declaration without a definition.
    pub fn ty(&self) -> TypeId {
        self.ty
    }
}

/// A qualified type contained in the SymCache, such as `const int`.
#[derive(Clone, Debug)]
pub struct QualifiedType {
    pub(crate) qualifiers: Qualifiers,
    pub(crate) ty: TypeId,
}

impl QualifiedType {
    /// The qualifiers applied to [`ty`](Self::ty).
    pub fn qualifiers(&self) -> Qualifiers {
        self.qualifiers
    }

    /// The qualified type.
    ///
    /// This is never another [`Type::Qualified`]. If the qualified type could not be resolved,
    /// [`SymCache::lookup_type`] returns `None` for this [`TypeId`].
    pub fn ty(&self) -> TypeId {
        self.ty
    }
}

/// A structure type contained in the SymCache.
#[derive(Clone, Debug)]
pub struct StructureType<'data> {
    pub(crate) name: Option<&'data str>,
    pub(crate) size: Option<Size>,
    pub(crate) base_classes: BaseClasses<'data>,
    pub(crate) members: StructureMembers<'data>,
}

impl<'data> StructureType<'data> {
    /// The name of the structure.
    ///
    /// `None` for anonymous structures.
    pub fn name(&self) -> Option<&'data str> {
        self.name
    }

    /// The size of the structure in memory, if known.
    pub fn size(&self) -> Option<Size> {
        self.size
    }

    /// The direct base classes recorded in the debug information, in declaration order.
    pub fn base_classes(&self) -> BaseClasses<'data> {
        self.base_classes.clone()
    }

    /// The data members of this structure in declaration order.
    pub fn members(&self) -> StructureMembers<'data> {
        self.members.clone()
    }
}

/// A base class of a [`StructureType`].
#[derive(Clone, Debug)]
pub struct BaseClass {
    pub(crate) ty: TypeId,
    pub(crate) offset: Option<Size>,
}

impl BaseClass {
    /// The base class type, resolved with [`SymCache::lookup_type`].
    pub fn ty(&self) -> TypeId {
        self.ty
    }

    /// The offset of the base class from the beginning of the derived structure, if known.
    pub fn offset(&self) -> Option<Size> {
        self.offset
    }
}

/// Iterator returned by [`StructureType::base_classes`].
#[derive(Clone, Debug)]
pub struct BaseClasses<'data>(BaseClassesInner<'data>);

/// A member of a [`StructureType`].
#[derive(Clone, Debug)]
pub struct StructureMember<'data> {
    pub(crate) name: Option<&'data str>,
    pub(crate) ty: TypeId,
    pub(crate) offset: Option<Size>,
    pub(crate) size: Option<Size>,
}

impl<'data> StructureMember<'data> {
    /// The name of the member, if it is not anonymous.
    pub fn name(&self) -> Option<&'data str> {
        self.name
    }

    /// The member type, resolved with [`SymCache::lookup_type`].
    pub fn ty(&self) -> TypeId {
        self.ty
    }

    /// The offset from the beginning of the structure.
    pub fn offset(&self) -> Option<Size> {
        self.offset
    }

    /// The size of this member's storage.
    ///
    /// If specified, this overrides the default size for the member's type.
    pub fn size(&self) -> Option<Size> {
        self.size
    }
}

/// Iterator returned by [`StructureType::members`].
#[derive(Clone, Debug)]
pub struct StructureMembers<'data>(StructureMembersInner<'data>);

/// A variable contained in the SymCache.
#[derive(Clone, Debug)]
pub struct Variable<'data, 'cache>(VariableInner<'data, 'cache>);

/// An Iterator that yields [`Variable`]s.
#[derive(Clone, Debug)]
pub struct VariableLocations<'data>(VariableLocationsInner<'data>);

/// A source location as included in the SymCache.
///
/// A `SourceLocation` represents source information about a particular instruction.
/// It always has a `[Function]` associated with it and may also have a `[File]` and a line number.
#[derive(Debug, Clone)]
pub struct SourceLocation<'data, 'cache>(SourceLocationInner<'data, 'cache>);

/// An Iterator that yields [`SourceLocation`]s, representing an inlining hierarchy.
#[derive(Debug, Clone)]
pub struct SourceLocations<'data, 'cache>(SourceLocationsInner<'data, 'cache>);

/// Iterator returned by [`SymCache::functions`]; see documentation there.
#[derive(Debug, Clone)]
pub struct Functions<'data>(FunctionsInner<'data>);

/// A helper struct for printing the functions contained in a symcache.
///
/// This struct's `Debug` impl prints the entry pcs and names of the
/// functions returned by [`SymCache::functions`], sorted first by entry pc
/// and then by name.
pub struct FunctionsDebug<'a>(pub &'a SymCache<'a>);

impl fmt::Debug for FunctionsDebug<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut vec: Vec<_> = self.0.functions().collect();

        vec.sort_by_key(|f| (f.entry_pc, f.name));
        for function in vec {
            writeln!(f, "{:>16x} {}", &function.entry_pc, function.name)?;
        }

        Ok(())
    }
}

/// Iterator returned by [`SymCache::files`]; see documentation there.
#[derive(Debug, Clone)]
pub struct Files<'data>(FilesInner<'data>);

/// A helper struct for printing the files contained in a symcache.
///
/// This struct's `Debug` impl prints the full paths of the
/// files returned by [`SymCache::files`] in sorted order.
pub struct FilesDebug<'a>(pub &'a SymCache<'a>);

impl fmt::Debug for FilesDebug<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut vec: Vec<_> = self.0.files().map(|f| f.full_path()).collect();

        vec.sort();
        for file in vec {
            writeln!(f, "{file}")?;
        }

        Ok(())
    }
}

/// Iterator returned by [`SourceLocation::variables`]; see documentation there.
#[derive(Debug, Clone)]
pub struct Variables<'data, 'cache>(VariablesInner<'data, 'cache>);

macro_rules! impl_version {
    ($([$version:ident, $module:ident]),+) => {
        #[derive(Clone)]
        pub(crate) enum SymCacheInner<'data> {
            $($version(crate::$module::SymCache<'data>),)+
        }

        impl std::fmt::Debug for SymCacheInner<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    $(SymCacheInner::$version(cache) => cache.fmt(f),)+
                }
            }
        }

        impl<'data> SymCache<'data> {
            /// Looks up an instruction address in the SymCache, yielding an iterator of [`SourceLocation`]s
            /// representing a hierarchy of inlined function calls.
            pub fn lookup(&self, addr: u64) -> SourceLocations<'data, '_> {
                match self.inner {
                    $(SymCacheInner::$version(ref cache) => cache.lookup(addr).into(),)+
                }
            }

            /// An iterator over the functions in this SymCache.
            ///
            /// Only functions with a valid entry pc, i.e., one not equal to `u32::MAX`,
            /// will be returned.
            /// Note that functions are *not* returned ordered by name or entry pc,
            /// but in insertion order, which is essentially random.
            pub fn functions(&self) -> Functions<'data> {
                match self.inner {
                    $(SymCacheInner::$version(ref cache) => cache.functions().into(),)+
                }
            }

            /// An iterator over the files in this SymCache.
            ///
            /// Note that files are *not* returned ordered by name or full path,
            /// but in insertion order, which is essentially random.
            pub fn files(&self) -> Files<'data> {
                match self.inner {
                    $(SymCacheInner::$version(ref cache) => cache.files().into(),)+
                }
            }

            /// Looks up a [`TypeId`] in the SymCache.
            ///
            /// Types are obtained through [`Variable`]s and need to be resolved with this method.
            pub fn lookup_type(&self, ty: TypeId) -> Option<Type<'data>> {
                match self.inner {
                    $(SymCacheInner::$version(ref cache) => cache.get_type(ty.0),)+
                }
            }
        }

        #[derive(Debug, Clone)]
        enum SourceLocationInner<'data, 'cache> {
            $($version(crate::$module::lookup::SourceLocation<'data, 'cache>),)+
        }

        impl<'data, 'cache> SourceLocation<'data, 'cache> {
            /// The source line corresponding to the instruction.
            ///
            /// 0 denotes an unknown line number.
            pub fn line(&self) -> u32 {
                match self.0 {
                    $(SourceLocationInner::$version(ref loc) => loc.line(),)+
                }
            }

            /// The source file corresponding to the instruction.
            pub fn file(&self) -> Option<File<'data>> {
                match self.0 {
                    $(SourceLocationInner::$version(ref loc) => loc.file(),)+
                }
            }

            /// The function corresponding to the instruction.
            pub fn function(&self) -> Function<'data> {
                match self.0 {
                    $(SourceLocationInner::$version(ref loc) => loc.function(),)+
                }
            }

            /// Variables visible in this frame at the current instruction.
            /// A visible variable can have no active locations at this PC.
            pub fn variables(&self) -> Variables<'data, 'cache> {
                match self.0 {
                    $(SourceLocationInner::$version(ref loc) => loc.variables().into(),)+
                }
            }
        }

        #[derive(Debug, Clone)]
        enum SourceLocationsInner<'data, 'cache> {
            $($version(crate::$module::lookup::SourceLocations<'data, 'cache>),)+
        }

        impl<'data, 'cache> Iterator for SourceLocations<'data, 'cache> {
            type Item = SourceLocation<'data, 'cache>;

            fn next(&mut self) -> Option<Self::Item> {
                match self.0 {
                    $(SourceLocationsInner::$version(ref mut locations) => locations.next().map(From::from),)+
                }
            }
        }

        #[derive(Debug, Clone)]
        enum FunctionsInner<'data> {
            $($version(crate::$module::lookup::Functions<'data>),)+
        }

        impl<'data> Iterator for Functions<'data> {
            type Item = Function<'data>;

            fn next(&mut self) -> Option<Self::Item> {
                match self.0 {
                    $(FunctionsInner::$version(ref mut functions) => functions.next().map(From::from),)+
                }
            }
        }

        #[derive(Debug, Clone)]
        enum FilesInner<'data> {
            $($version(crate::$module::lookup::Files<'data>),)+
        }

        impl<'data> Iterator for Files<'data> {
            type Item = File<'data>;

            fn next(&mut self) -> Option<Self::Item> {
                match self.0 {
                    $(FilesInner::$version(ref mut files) => files.next().map(From::from),)+
                }
            }
        }

        #[derive(Debug, Clone)]
        enum VariablesInner<'data, 'cache> {
            $($version(crate::$module::lookup::Variables<'data, 'cache>),)+
        }

        impl<'data, 'cache> Iterator for Variables<'data, 'cache> {
            type Item = Variable<'data, 'cache>;

            fn next(&mut self) -> Option<Self::Item> {
                match self.0 {
                    $(VariablesInner::$version(ref mut variables) => variables.next().map(From::from),)+
                }
            }
        }

        #[derive(Debug, Clone)]
        enum VariableInner<'data, 'cache> {
            $($version(crate::$module::lookup::Variable<'data, 'cache>),)+
        }

        impl<'data, 'cache> Variable<'data, 'cache> {
            /// The variable name.
            pub fn name(&self) -> Option<&'data str> {
                match self.0 {
                    $(VariableInner::$version(ref var) => var.name(),)+
                }
            }

            /// The kind of the variable.
            pub fn kind(&self) -> VariableKind {
                match self.0 {
                    $(VariableInner::$version(ref var) => var.kind(),)+
                }
            }

            /// The resolved type of this variable, if known.
            pub fn ty(&self) -> Option<Type<'data>> {
                match self.0 {
                    $(VariableInner::$version(ref var) => var.ty(),)+
                }
            }

            /// All valid and active locations of this variable at the current instruction.
            pub fn locations(&self) -> VariableLocations<'data> {
                match self.0 {
                    $(VariableInner::$version(ref var) => var.locations().into(),)+
                }
            }
        }

        #[derive(Debug, Clone)]
        enum VariableLocationsInner<'data> {
            $($version(crate::$module::lookup::VariableLocations<'data>),)+
        }

        #[derive(Debug, Clone)]
        enum BaseClassesInner<'data> {
            $($version(crate::$module::lookup::BaseClasses<'data>),)+
        }

        impl Iterator for BaseClasses<'_> {
            type Item = BaseClass;

            fn next(&mut self) -> Option<Self::Item> {
                match self.0 {
                    $(BaseClassesInner::$version(ref mut bases) => bases.next(),)+
                }
            }
        }

        #[derive(Debug, Clone)]
        enum StructureMembersInner<'data> {
            $($version(crate::$module::lookup::StructureMembers<'data>),)+
        }

        impl<'data> Iterator for StructureMembers<'data> {
            type Item = StructureMember<'data>;

            fn next(&mut self) -> Option<Self::Item> {
                match self.0 {
                    $(StructureMembersInner::$version(ref mut members) => members.next(),)+
                }
            }
        }

        impl<'data> Iterator for VariableLocations<'data> {
            type Item = VariableLocationInfo;

            fn next(&mut self) -> Option<Self::Item> {
                match self.0 {
                    $(VariableLocationsInner::$version(ref mut loc) => loc.next().map(From::from),)+
                }
            }
        }

        $(
            impl<'data, 'cache> From<crate::$module::lookup::SourceLocations<'data, 'cache>>
                for SourceLocations<'data, 'cache>
            {
                fn from(value: crate::$module::lookup::SourceLocations<'data, 'cache>) -> Self {
                    Self(SourceLocationsInner::$version(value))
                }
            }

            impl<'data, 'cache> From<crate::$module::lookup::SourceLocation<'data, 'cache>>
                for SourceLocation<'data, 'cache>
            {
                fn from(value: crate::$module::lookup::SourceLocation<'data, 'cache>) -> Self {
                    Self(SourceLocationInner::$version(value))
                }
            }

            impl<'data> From<crate::$module::lookup::Functions<'data>> for Functions<'data> {
                fn from(value: crate::$module::lookup::Functions<'data>) -> Self {
                    Self(FunctionsInner::$version(value))
                }
            }

            impl<'data> From<crate::$module::lookup::Files<'data>> for Files<'data> {
                fn from(value: crate::$module::lookup::Files<'data>) -> Self {
                    Self(FilesInner::$version(value))
                }
            }

            impl<'data, 'cache> From<crate::$module::lookup::Variables<'data, 'cache>> for Variables<'data, 'cache> {
                fn from(value: crate::$module::lookup::Variables<'data, 'cache>) -> Self {
                    Self(VariablesInner::$version(value))
                }
            }

            impl<'data, 'cache> From<crate::$module::lookup::Variable<'data, 'cache>> for Variable<'data, 'cache> {
                fn from(value: crate::$module::lookup::Variable<'data, 'cache>) -> Self {
                    Self(VariableInner::$version(value))
                }
            }

            impl<'data> From<crate::$module::lookup::VariableLocations<'data>> for VariableLocations<'data> {
                fn from(value: crate::$module::lookup::VariableLocations<'data>) -> Self {
                    Self(VariableLocationsInner::$version(value))
                }
            }

            impl<'data> From<crate::$module::lookup::BaseClasses<'data>> for BaseClasses<'data> {
                fn from(value: crate::$module::lookup::BaseClasses<'data>) -> Self {
                    Self(BaseClassesInner::$version(value))
                }
            }

            impl<'data> From<crate::$module::lookup::StructureMembers<'data>> for StructureMembers<'data> {
                fn from(value: crate::$module::lookup::StructureMembers<'data>) -> Self {
                    Self(StructureMembersInner::$version(value))
                }
            }
        )+
    };
}

impl_version!([V9, v9]);
