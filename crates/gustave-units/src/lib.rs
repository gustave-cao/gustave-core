//! Dimensioned quantities for the Gustave CAD suite.
//!
//! Internal base units are chosen for mechanical CAD: **millimetre**, kilogram, second,
//! ampere, kelvin, mole, candela and **radian** (angle is treated as its own dimension so
//! that lengths and angles can never be mixed up silently).
//!
//! ```
//! use gustave_units::{Quantity, Dimension};
//! let q: Quantity = "1 in".parse().unwrap();
//! assert_eq!(q.dimension(), Dimension::LENGTH);
//! assert!((q.value_in("mm").unwrap() - 25.4).abs() < 1e-12);
//! ```

mod dimension;
mod quantity;
mod registry;

pub use dimension::Dimension;
pub use quantity::{Quantity, UnitError, parse_number};
pub use registry::{Unit, UnitExpr, lookup_unit, parse_unit_expr};
