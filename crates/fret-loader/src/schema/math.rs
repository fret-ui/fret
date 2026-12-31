//! Fixed-signature scalar functions shared by the verifier and authoring tools.
use crate::expr_dag::{ARITH_ATAN2, ARITH_COS, ARITH_HYPOT, ARITH_SIN, ARITH_SQRT};
use crate::type_table::{TY_ANGLE_ID, TY_INT_ID, TY_NUMBER_ID, TY_RATIO_ID};

/// Wire constraints for homogeneous positional scalar operands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MathSignature {
    /// One numeric input yielding a number.
    NumericToNumber = 0,
    /// Two numeric inputs yielding a number.
    NumericPairToNumber = 1,
    /// Numeric or angular input yielding a number.
    NumericOrAngleToNumber = 2,
    /// Ordered numeric pair `(y, x)` yielding an angle.
    NumericPairToAngle = 3,
}

impl MathSignature {
    /// Parameter names in source order. Calls are positional only.
    pub const fn parameters(self) -> &'static [&'static str] {
        match self {
            Self::NumericToNumber => &["x"],
            Self::NumericPairToNumber => &["x", "y"],
            Self::NumericOrAngleToNumber => &["angle"],
            Self::NumericPairToAngle => &["y", "x"],
        }
    }

    /// Returns the required positional argument count.
    pub const fn arity(self) -> usize {
        self.parameters().len()
    }

    /// Allowed non-null types of each operand.
    pub const fn input_types(self) -> &'static [u16] {
        match self {
            Self::NumericOrAngleToNumber => &[TY_INT_ID, TY_NUMBER_ID, TY_RATIO_ID, TY_ANGLE_ID],
            _ => &[TY_INT_ID, TY_NUMBER_ID, TY_RATIO_ID],
        }
    }

    /// Returns the exact built-in result type ID.
    pub const fn return_type(self) -> u16 {
        match self {
            Self::NumericPairToAngle => TY_ANGLE_ID,
            _ => TY_NUMBER_ID,
        }
    }
}

/// One fixed definition in the scalar math Prelude.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MathIntrinsic {
    pub(crate) name: &'static str,
    pub(crate) mode: u16,
    pub(crate) signature: MathSignature,
}

impl MathIntrinsic {
    /// All scalar functions recognized by the shared schema.
    pub const ALL: &'static [Self] = &[
        Self {
            name: "sin",
            mode: ARITH_SIN,
            signature: MathSignature::NumericOrAngleToNumber,
        },
        Self {
            name: "cos",
            mode: ARITH_COS,
            signature: MathSignature::NumericOrAngleToNumber,
        },
        Self {
            name: "atan2",
            mode: ARITH_ATAN2,
            signature: MathSignature::NumericPairToAngle,
        },
        Self {
            name: "sqrt",
            mode: ARITH_SQRT,
            signature: MathSignature::NumericToNumber,
        },
        Self {
            name: "hypot",
            mode: ARITH_HYPOT,
            signature: MathSignature::NumericPairToNumber,
        },
    ];

    /// Returns the spelling used in source calls.
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// Returns the arithmetic mode encoded in the VM instruction.
    pub const fn mode(self) -> u16 {
        self.mode
    }

    /// Returns the operand and result constraints for this function.
    pub const fn signature(self) -> MathSignature {
        self.signature
    }

    /// Resolves a source spelling to a supported scalar function.
    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|entry| entry.name == name)
    }

    /// Resolves an arithmetic mode to a scalar function when applicable.
    pub fn by_mode(mode: u16) -> Option<Self> {
        Self::ALL.iter().copied().find(|entry| entry.mode == mode)
    }
}

impl std::fmt::Display for MathIntrinsic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let input = if self.signature.input_types().contains(&TY_ANGLE_ID) {
            "Number | Angle"
        } else {
            "Number"
        };
        write!(f, "{}(", self.name)?;
        for (index, parameter) in self.signature.parameters().iter().enumerate() {
            if index != 0 {
                f.write_str(", ")?;
            }
            write!(f, "{parameter}: {input}")?;
        }
        f.write_str(match self.signature.return_type() {
            TY_ANGLE_ID => ") -> Angle",
            _ => ") -> Number",
        })
    }
}
