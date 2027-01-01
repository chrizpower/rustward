use super::{
    Catalog, Error, Selection,
    prepare::{self, INPUTS_FILE, Inputs},
    read_id, versions,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) fn ensure(
    catalog: &Catalog,
    inputs: &Inputs<'_>,
    fingerprint: &str,
) -> Result<Value, Error> {
    let expected = hex::encode(Sha256::digest(fingerprint));
    let active = match read_id(catalog, "active") {
        Ok(version) => {
            let selection = Selection::retained(catalog, version)?;
            if matches_inputs(catalog, &selection, &expected)? {
                selection.verify(catalog)?;
                return Ok(
                    json!({"version": selection.version, "changed": false, "created": false}),
                );
            }
            Some(selection.version)
        }
        Err(Error::Missing) => None,
        Err(error) => return Err(error),
    };
    for selection in versions(catalog)? {
        if active.as_ref() == Some(&selection.version) {
            continue;
        }
        if matches_inputs(catalog, &selection, &expected)? {
            selection.activate(catalog)?;
            return Ok(json!({"version": selection.version, "changed": true, "created": false}));
        }
    }
    let version = prepare::create(catalog, inputs, fingerprint)?;
    Selection::retained(catalog, version.clone())?.activate(catalog)?;
    Ok(json!({"version": version, "changed": true, "created": true}))
}

fn matches_inputs(catalog: &Catalog, selection: &Selection, expected: &str) -> Result<bool, Error> {
    let (_, manifest) = catalog.read_version(&selection.version, &selection.manifest)?;
    Ok(manifest
        .files
        .get(INPUTS_FILE)
        .is_some_and(|file| file.sha256 == expected))
}
