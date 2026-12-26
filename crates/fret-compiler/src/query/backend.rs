//! The build graph shares position-independent dependencies. Only reports read locations.
use super::*;
use crate::{
    hir::ModuleSnapshot,
    hir_lint::LintReport,
    sema::{SemaUniverse, lut::ThemeSkinLut},
};

#[derive(Default)]
pub(crate) struct Inputs {
    pub specs: BTreeMap<PackageId, PackageSpec>,
    pub libraries: BTreeMap<PackageId, Arc<CompiledLibrary>>,
    pub snapshots: BTreeMap<FileId, ModuleSnapshot>,
    pub scopes: BTreeMap<FileId, Arc<ModuleScope>>,
    pub tables: BTreeMap<FileId, Arc<ModuleItemTable>>,
    pub typed: BTreeMap<OwnerId, Arc<crate::sema::expr::TypedBody>>,
    pub paths: BTreeMap<FileId, String>,
    contracts: BTreeMap<OwnerId, Arc<ComponentContract>>,
    skins: BTreeMap<OwnerId, crate::sema::SkinSummary>,
    edges: Vec<MemoKey>,
}
impl Inputs {
    pub fn universe(&self) -> SemaUniverse<'_> {
        SemaUniverse {
            function_reads: Default::default(),
            snapshots: &self.snapshots,
            scopes: &self.scopes,
            paths: &self.paths,
            component_contracts: &self.contracts,
            skins: &self.skins,
        }
    }
}
impl QueryDb {
    fn build_inputs(&mut self, root: PackageId) -> Result<Inputs, QueryError> {
        let mut data = Inputs::default();
        let mut pending = vec![root];
        while let Some(pkg) = pending.pop() {
            if data.specs.contains_key(&pkg) {
                continue;
            }
            let spec = self
                .package_spec(pkg)
                .ok_or(QueryError::MissingPackage(pkg))?
                .clone();
            pending.extend(spec.dependencies.values().copied().chain(spec.mod_target));
            data.edges.extend([
                MemoKey::Package(Q::Package, pkg),
                MemoKey::Package(Q::CompiledLibrary, pkg),
            ]);
            data.libraries
                .insert(pkg, self.compiled_library_inner(pkg)?);
            for (&id, c) in &data.libraries[&pkg].components {
                data.contracts.insert(id, Arc::new(c.contract.clone()));
            }
            for &file in spec.files.keys() {
                let status = self.snapshot(file)?.status();
                if status != FrontendStatus::Valid {
                    return Err(QueryError::Frontend(file, status));
                }
                self.items(file)?;
                self.bodies(file)?;
                data.snapshots
                    .insert(file, ModuleSnapshot::new(file, self.lower(file)?));
                data.paths.insert(file, self.file_path(file));
                data.scopes.insert(file, self.module_scope_inner(file)?);
                data.tables
                    .insert(file, self.module_item_table_inner(file)?);
                data.typed
                    .extend(self.module_semantics_inner(file)?.bodies.clone());
                data.edges.push(MemoKey::File(Q::ModuleSemantics, file));
                data.skins.extend(data.tables[&file].skins.clone());
                data.edges.extend(
                    [Q::ItemTree, Q::Hir, Q::ModuleScope, Q::ModuleItemTable]
                        .map(|k| MemoKey::File(k, file)),
                );
            }
            data.specs.insert(pkg, spec);
        }
        Ok(data)
    }
    fn specialize(
        &mut self,
        pkg: PackageId,
        inputs: &Inputs,
    ) -> Result<Arc<ThemeSkinLut>, QueryError> {
        let key = MemoKey::Package(Q::ThemeSkinLut, pkg);
        let v = self.stage(key, &inputs.edges, |_| {
            Ok(Value::Lut(Arc::new(crate::sema::lut::specialize(inputs)?)))
        })?;
        Ok(extract!(v, Lut))
    }
    /// Evaluate the finite skin state space for every reachable theme.
    pub fn theme_skin_lut(&mut self, pkg: PackageId) -> Result<Arc<ThemeSkinLut>, QueryError> {
        self.request(|db| {
            if let Some(v) = db.current(MemoKey::Package(Q::ThemeSkinLut, pkg)) {
                return Ok(extract!(v, Lut));
            }
            let inputs = db.build_inputs(pkg)?;
            db.specialize(pkg, &inputs)
        })
    }
    /// Check the package after specialization, retaining unresolved proof obligations.
    pub fn lint_package(&mut self, pkg: PackageId) -> Result<Arc<LintReport>, QueryError> {
        self.request(|db| {
            let key = MemoKey::Package(Q::LintPackage, pkg);
            if let Some(v) = db.current(key) {
                return Ok(extract!(v, Report));
            }
            let inputs = db.build_inputs(pkg)?;
            let lut = db.specialize(pkg, &inputs)?;
            let mut edges = inputs.edges.clone();
            edges.push(MemoKey::Package(Q::ThemeSkinLut, pkg));
            edges.extend(inputs.snapshots.keys().map(|&f| MemoKey::File(Q::Lower, f)));
            let v = db.stage(key, &edges, |_| {
                Ok(Value::Report(Arc::new(crate::hir_lint::check(
                    pkg, &inputs, &lut,
                ))))
            })?;
            Ok(extract!(v, Report))
        })
    }
    /// Encode the current App or Mod into an unsigned v1 bundle.
    pub fn emit_package_rom(&mut self, pkg: PackageId) -> Result<Arc<[u8]>, QueryError> {
        self.request(|db| Ok(db.rom(pkg)?.bytes.clone()))
    }
    fn rom(&mut self, pkg: PackageId) -> Result<Arc<crate::hir_emit::Product>, QueryError> {
        let key = MemoKey::Package(Q::EmitPackageRom, pkg);
        if let Some(v) = self.current(key) {
            return Ok(extract!(v, Product));
        }
        let mut inputs = self.build_inputs(pkg)?;
        let lut = self.specialize(pkg, &inputs)?;
        inputs.edges.push(MemoKey::Package(Q::ThemeSkinLut, pkg));
        let v = self.stage(key, &inputs.edges, |_| {
            Ok(Value::Product(
                crate::hir_emit::encode(pkg, &inputs, &lut)?.into(),
            ))
        })?;
        Ok(extract!(v, Product))
    }
    /// Pack a Mod bundle into a canonical v1 archive.
    pub fn emit_project_archive(&mut self, pkg: PackageId) -> Result<Arc<[u8]>, QueryError> {
        self.request(|db| {
            let key = MemoKey::Package(Q::EmitProjectArchive, pkg);
            if let Some(v) = db.current(key) {
                return Ok(extract!(v, Binary));
            }
            let product = db.rom(pkg)?;
            let v = db.stage(key, &[MemoKey::Package(Q::EmitPackageRom, pkg)], |_| {
                let archive = crate::emit::container::archive(
                    &product.bytes,
                    product.assets.iter().cloned(),
                    &crate::CompileOptions::default().mount_profile,
                )
                .map_err(crate::hir_emit::error)?;
                Ok(Value::Binary(archive.into()))
            })?;
            Ok(extract!(v, Binary))
        })
    }
}
