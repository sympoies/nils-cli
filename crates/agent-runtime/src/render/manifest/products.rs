use super::*;

pub(crate) const REQUIRED_PRODUCTS: &[&str] = &["codex", "claude"];

impl RuntimeRootsProducts {
    pub(crate) fn names(&self) -> &'static [&'static str] {
        if self.hermes.is_some() {
            &["codex", "claude", "hermes"]
        } else {
            REQUIRED_PRODUCTS
        }
    }

    pub(crate) fn get(&self, product: &str) -> Option<&ProductRoot> {
        match product {
            "codex" => Some(&self.codex),
            "claude" => Some(&self.claude),
            "hermes" => self.hermes.as_ref(),
            _ => None,
        }
    }
}

pub(crate) fn load_products(
    root: &Path,
) -> Result<(ProductCapabilitiesManifest, RuntimeRootsManifest), ManifestError> {
    let dir = root.join("manifests");
    let caps = dir.join("product-capabilities.yaml");
    let roots = dir.join("runtime-roots.yaml");
    let capabilities = load::<ProductCapabilitiesManifest>(&caps, root)?;
    let runtime = load::<RuntimeRootsManifest>(&roots, root)?;
    if capabilities.products.hermes.is_some() != runtime.products.hermes.is_some() {
        return Err(ManifestError::Product {
            file: if runtime.products.hermes.is_some() { caps } else { roots },
            message: "missing product hermes. Declare hermes in both product-capabilities.yaml and runtime-roots.yaml or neither".into(),
        });
    }
    Ok((capabilities, runtime))
}

// Standalone link maps for required products need no kit manifests.
pub(crate) fn require_product(root: &Path, product: &str) -> Result<(), ManifestError> {
    let dir = root.join("manifests");
    let names = if dir.join("runtime-roots.yaml").exists()
        || dir.join("product-capabilities.yaml").exists()
    {
        load_products(root)?.1.products.names()
    } else {
        REQUIRED_PRODUCTS
    };
    if !names.contains(&product) {
        return Err(ManifestError::Product {
            file: dir,
            message: format!(
                "unknown --product `{product}`. Available products: {}",
                names.join(", ")
            ),
        });
    }
    Ok(())
}

impl ManifestSet {
    pub(super) fn validate_products(&self, dir: &Path) -> Result<(), ManifestError> {
        if self.runtime_roots.products.hermes.is_some() {
            return Ok(());
        }
        let invalid = if self
            .skills
            .skills
            .iter()
            .any(|s| s.products.hermes.is_some())
        {
            "skills.yaml"
        } else if self
            .agents
            .agents
            .iter()
            .any(|a| a.products.hermes.is_some())
        {
            "agents.yaml"
        } else if self
            .plugins
            .plugins
            .iter()
            .any(|p| p.product_manifests.hermes.is_some())
        {
            "plugins.yaml"
        } else {
            return Ok(());
        };
        Err(ManifestError::Product {
            file: dir.join(invalid),
            message: "undeclared product hermes".into(),
        })
    }
}
