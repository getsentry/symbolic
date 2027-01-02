use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use pdb_addr2line::pdb::{
    CrossModuleExports, CrossModuleImports, CrossModuleRef, ItemIndex, ModuleInfo, ModuleRef,
    TypeIndex,
};

use crate::pdb::{PdbDebugInfo, PdbTypeRef};

/// Type resolver which resolves cross module type references.
///
/// A type may be a reference to a type in another module, which then maps to the global type
/// information (`TPI`). Types in the `TPI` always reference other types in the `TPI` directly and
/// do not need to be resolved with [`Self::resolve_type`].
pub struct TypeResolver<'d> {
    debug_info: &'d PdbDebugInfo<'d>,
    module: &'d ModuleInfo<'d>,
    imports: OnceCell<Option<CrossModuleImports<'d>>>,
    exports: RefCell<HashMap<ModuleRef, Option<CrossModuleExports>>>,
}

impl<'d> TypeResolver<'d> {
    pub fn new(debug_info: &'d PdbDebugInfo<'d>, module: &'d ModuleInfo<'d>) -> Self {
        Self {
            debug_info,
            module,
            imports: OnceCell::new(),
            exports: RefCell::default(),
        }
    }

    pub fn resolve_type(&self, index: TypeIndex) -> Option<PdbTypeRef> {
        match index.is_cross_module() {
            true => self.resolve_import(index),
            false => Some(index),
        }
        .map(PdbTypeRef::new)
    }

    fn resolve_import(&self, index: TypeIndex) -> Option<TypeIndex> {
        let imports = self
            .imports
            .get_or_init(|| self.module.imports().ok())
            .as_ref()?;

        let CrossModuleRef(module_ref, local_index) = imports.resolve_import(index).ok()?;

        let mut exports = self.exports.borrow_mut();
        let exports = exports
            .entry(module_ref)
            .or_insert_with(|| {
                let module = self.debug_info.get_module_by_ref(module_ref).ok()??;
                module.exports().ok()
            })
            .as_ref()?;

        exports
            .resolve_import(local_index)
            .ok()?
            // We specifically only support a single layer of cross module indices.
            .filter(|index| !index.is_cross_module())
    }
}
