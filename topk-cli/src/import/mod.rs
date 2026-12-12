macro_rules! invalid {
    ($($arg:tt)*) => {
        $crate::import::Error::InvalidArgument(format!($($arg)*))
    };
}

macro_rules! bail {
    ($($arg:tt)*) => {
        return Err(invalid!($($arg)*))
    };
}

macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => {
        if !$cond {
            bail!($($arg)*);
        }
    };
}

mod error;
mod plan;
mod run;
mod sink;
pub mod source;
mod value;

pub use error::Error;
pub use plan::{collection_name, Field, Plan, Schema, Spec};
pub use run::{
    Aimd, Event, ExecuteOpts, ImportStream, Outcome, Run, RunId, RunOptions, WriteProgress,
};
pub use sink::{Destination, Parquet, Sink, To};
