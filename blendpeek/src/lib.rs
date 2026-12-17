//! Read Blender `.blend` files without Blender.
//!
//! The file is parsed from its own SDNA (the struct catalog every .blend
//! carries), so any Blender version from 2.5 to 5.x is read the same way:
//! [`file::BlendFile`] loads and indexes blocks, [`view::SRef`] reads fields by
//! name, and [`model::Builder`] turns it all into a [`model::Summary`].
//!
//! The other direction needs Blender: [`scene::parse`] reads a scene written in
//! the summary's style and [`build::run`] has Blender make the file.

pub mod anim;
pub mod build;
pub mod bytes;
pub mod check;
pub mod diff;
pub mod dna;
pub mod error;
pub mod file;
pub mod fmt;
pub mod geom;
pub mod ids;
pub mod model;
pub mod nodes;
pub mod props;
pub mod scene;
pub mod show;
pub mod text;
pub mod view;
