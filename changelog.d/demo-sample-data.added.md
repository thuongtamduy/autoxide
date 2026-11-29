- `autoxide demo` now loads sample data on start, through each module's service: module `menus` contributes a
  website menu `main` (Home, About, Contact) as its sample data (`SampleData`), which also goes to new tenants
  provisioned by a plan with sample data. Running the demo again adds nothing twice. `autoxide serve` never loads
  sample data.
