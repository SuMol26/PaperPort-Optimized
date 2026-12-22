//! Noyau de Liasse : tout ce qui touche aux documents, sans interface.
//!
//! - [`library`] : dossiers et fichiers, avec annulation des opérations ;
//! - [`pages`] : empiler, séparer, tourner, déplacer des pages PDF ;
//! - [`compose`] : numéros de page, plusieurs pages par feuille, page vide ;
//! - [`export`] : autres formats, couleurs et résolutions ;
//! - [`retouch`] : redresser, nettoyer, éclaircir une page numérisée ;
//! - [`annot`] : annotations PDF standard ;
//! - [`forms`] : remplir un formulaire ;
//! - [`protect`] : mots de passe et permissions ;
//! - [`engine`] : rendu en arrière-plan, vignettes et indexation ;
//! - [`index`] : recherche plein texte.

pub mod annot;
pub mod compose;
pub mod convert;
pub mod engine;
pub mod export;
pub mod forms;
pub mod geom;
pub mod images;
pub mod index;
pub mod library;
pub mod naming;
pub mod pages;
pub mod pdfium;
mod preview;
pub mod protect;
pub mod retouch;
pub mod thumbs;
pub mod update;
pub mod words;
