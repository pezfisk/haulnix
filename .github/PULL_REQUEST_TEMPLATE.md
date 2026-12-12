## Summary

Describe the change and why it is needed.

## Related issue

Link the issue this pull request resolves, or write "None".

## Type of change

- [ ] Bug fix
- [ ] New feature
- [ ] Refactor or internal cleanup
- [ ] Documentation
- [ ] Packaging or CI
- [ ] Dependency update

## Verification

Commands run locally:

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -W clippy::all -D warnings
cargo test --locked
cargo build --locked
```

When dependencies change, also run:

```bash
cargo machete
cargo deny check
```

CI cannot exercise the GUI, Proton, DLL injection, the Flatpak Steam sandbox,
or packaging. Complete the real-system checklist below, or state honestly what
you could not test.

## Real-system testing

- [ ] Tested the GUI on a real desktop
- [ ] Tested native Steam
- [ ] Tested Flatpak Steam
- [ ] Launched Euro Truck Simulator 2 with TruckersMP
- [ ] Launched American Truck Simulator with TruckersMP
- [ ] Verified the injector loaded the core DLL
- [ ] Installed and removed a game mod
- [ ] Built or installed a release package
- [ ] I could not test on a real system. Explain what remains unverified:

## Checklist

- [ ] The change is limited to the scope described above
- [ ] Documentation is updated where behaviour or requirements changed
- [ ] `CHANGELOG.md` is updated when the change is user visible
- [ ] No game files, Microsoft binaries, or other non-redistributable content are bundled
- [ ] The contribution is licensed under the project's MIT license
