//! One checked traversal for both compact JSON and the tree used by other formats.
//! A writer stores only separator state per open container. The tree builder owns
//! the keys and values only when the caller actually needs random access.
use super::{ConfigError, Json, JsonWriter};

pub(super) trait Sink {
    type Node;
    type Array;
    type Object;
    fn null(&mut self) -> Self::Node;
    fn boolean(&mut self, value: bool) -> Self::Node;
    fn integer(&mut self, value: i64) -> Self::Node;
    fn number(&mut self, text: String) -> Self::Node;
    fn string(&mut self, text: &str) -> Self::Node;
    fn array(&mut self, len: usize) -> Self::Array;
    fn item(
        &mut self,
        array: &mut Self::Array,
        emit: impl FnOnce(&mut Self) -> Result<Self::Node, ConfigError>,
    ) -> Result<(), ConfigError>;
    fn end_array(&mut self, array: Self::Array) -> Self::Node;
    fn object(&mut self, len: usize) -> Self::Object;
    fn field(
        &mut self,
        object: &mut Self::Object,
        key: &str,
        emit: impl FnOnce(&mut Self) -> Result<Self::Node, ConfigError>,
    ) -> Result<(), ConfigError>;
    fn end_object(&mut self, object: Self::Object) -> Self::Node;

    fn tagged(
        &mut self,
        key: &str,
        emit: impl FnOnce(&mut Self) -> Result<Self::Node, ConfigError>,
    ) -> Result<Self::Node, ConfigError> {
        let mut object = self.object(1);
        self.field(&mut object, key, emit)?;
        Ok(self.end_object(object))
    }
}

pub(super) struct Tree;

impl Sink for Tree {
    type Node = Json;
    type Array = Vec<Json>;
    type Object = Vec<(String, Json)>;
    fn null(&mut self) -> Json {
        Json::Null
    }
    fn boolean(&mut self, value: bool) -> Json {
        Json::Bool(value)
    }
    fn integer(&mut self, value: i64) -> Json {
        Json::Number(value.to_string())
    }
    fn number(&mut self, text: String) -> Json {
        Json::Number(text)
    }
    fn string(&mut self, text: &str) -> Json {
        Json::String(text.to_owned())
    }
    fn array(&mut self, len: usize) -> Self::Array {
        Vec::with_capacity(len)
    }
    fn item(
        &mut self,
        array: &mut Self::Array,
        emit: impl FnOnce(&mut Self) -> Result<Json, ConfigError>,
    ) -> Result<(), ConfigError> {
        array.push(emit(self)?);
        Ok(())
    }
    fn end_array(&mut self, array: Self::Array) -> Json {
        Json::Array(array)
    }
    fn object(&mut self, len: usize) -> Self::Object {
        Vec::with_capacity(len)
    }
    fn field(
        &mut self,
        object: &mut Self::Object,
        key: &str,
        emit: impl FnOnce(&mut Self) -> Result<Json, ConfigError>,
    ) -> Result<(), ConfigError> {
        object.push((key.to_owned(), emit(self)?));
        Ok(())
    }
    fn end_object(&mut self, object: Self::Object) -> Json {
        Json::Object(object)
    }
}

fn separator(writer: &mut JsonWriter, started: &mut bool) {
    if *started {
        writer.push_char(',');
    }
    *started = true;
}

impl Sink for JsonWriter {
    type Node = ();
    type Array = bool;
    type Object = bool;
    fn null(&mut self) {
        self.push_null();
    }
    fn boolean(&mut self, value: bool) {
        self.push_bool(value);
    }
    fn integer(&mut self, value: i64) {
        self.push_i64(value);
    }
    fn number(&mut self, text: String) {
        self.push_raw(&text);
    }
    fn string(&mut self, text: &str) {
        self.push_str(text);
    }
    fn array(&mut self, _: usize) -> bool {
        self.push_char('[');
        false
    }
    fn item(
        &mut self,
        started: &mut bool,
        emit: impl FnOnce(&mut Self) -> Result<(), ConfigError>,
    ) -> Result<(), ConfigError> {
        separator(self, started);
        emit(self)
    }
    fn end_array(&mut self, _: bool) {
        self.push_char(']');
    }
    fn object(&mut self, _: usize) -> bool {
        self.push_char('{');
        false
    }
    fn field(
        &mut self,
        started: &mut bool,
        key: &str,
        emit: impl FnOnce(&mut Self) -> Result<(), ConfigError>,
    ) -> Result<(), ConfigError> {
        separator(self, started);
        self.push_str(key);
        self.push_char(':');
        emit(self)
    }
    fn end_object(&mut self, _: bool) {
        self.push_char('}');
    }
}
