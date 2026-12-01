//! The `DELETE` builder.

use std::marker::PhantomData;

use sqlx_core::database::Database;
use sqlx_core::error::Result;
use sqlx_core::executor::Executor;
use sqlx_core::from_row::FromRow;
use sqlx_core::query::query_with;
use sqlx_core::query_as::query_as_with;
use sqlx_core::sql_str::{AssertSqlSafe, SqlSafeStr};

use crate::exec::{Db, Transaction};
use crate::plan::backend::{Dialect, SupportsDeleteLimit, SupportsReturning, SupportsSourceSuffix};
use crate::plan::dml::Returning;
use crate::plan::expr::Expr;
use crate::plan::join::TableSource;
use crate::plan::query::{DeletePlan, DeleteRenderer};
use crate::schema::Table;

/// A pending `DELETE`.
pub struct Delete<D: Dialect + Clone, T: Table> {
    db: Db<D>,
    source: TableSource,
    limit: Option<u64>,
    filters: Vec<Expr<bool, D>>,
    _marker: PhantomData<fn() -> T>,
}

impl<D: Dialect + Clone, T: Table> Delete<D, T> {
    pub(crate) fn new(db: Db<D>) -> Self {
        Self {
            db,
            source: TableSource::new(T::DEF, None),
            limit: None,
            filters: Vec::new(),
            _marker: PhantomData,
        }
    }

    /// Limits how many rows the delete may affect.
    ///
    /// Available only for dialects that implement [`SupportsDeleteLimit`]. The
    /// dialect decides the spelling, for example SQL Server's
    /// `DELETE TOP (n) FROM ...` or MySQL's `DELETE ... LIMIT n`.
    pub fn limit(mut self, limit: u64) -> Self
    where
        D: SupportsDeleteLimit,
    {
        self.limit = Some(limit);
        self
    }

    /// Attaches an opaque, dialect-defined suffix to the target table.
    pub fn with_source_suffix(mut self, suffix: &'static str) -> Self
    where
        D: SupportsSourceSuffix,
    {
        self.source.suffix = Some(suffix);
        self
    }

    /// Adds a filter predicate.
    pub fn filter(mut self, filter: Expr<bool, D>) -> Self {
        self.filters.push(filter);
        self
    }

    /// Renders `DELETE ... RETURNING *` and decodes the deleted rows when
    /// executed.
    ///
    /// Available only for dialects that implement [`SupportsReturning`].
    pub fn returning(self) -> Returning<Self>
    where
        D: SupportsReturning,
    {
        Returning::new(self)
    }

    /// Executes the statement.
    pub async fn exec(mut self) -> Result<<D::DB as Database>::QueryResult>
    where
        <D::DB as Database>::Arguments: sqlx_core::arguments::IntoArguments<D::DB>,
        for<'c> &'c mut <D::DB as Database>::Connection: Executor<'c, Database = D::DB>,
    {
        let (sql, arguments) = self.render(false)?;
        query_with::<D::DB, _>(AssertSqlSafe(sql).into_sql_str(), arguments)
            .execute(self.db.pool())
            .await
    }

    /// Executes the statement inside a transaction.
    pub async fn exec_in(
        mut self,
        tx: &mut Transaction<'_, D>,
    ) -> Result<<D::DB as Database>::QueryResult>
    where
        <D::DB as Database>::Arguments: sqlx_core::arguments::IntoArguments<D::DB>,
        for<'c> &'c mut <D::DB as Database>::Connection: Executor<'c, Database = D::DB>,
    {
        let (sql, arguments) = self.render(false)?;
        query_with::<D::DB, _>(AssertSqlSafe(sql).into_sql_str(), arguments)
            .execute(tx.connection())
            .await
    }

    fn render(&mut self, returning: bool) -> Result<(String, <D::DB as Database>::Arguments)> {
        let mut writer = self.db.writer();
        D::Delete::default().write(
            DeletePlan {
                table: self.source,
                limit: self.limit,
                filters: &mut self.filters,
                returning,
            },
            &mut writer,
        )?;
        Ok(writer.finish())
    }
}

impl<D: Dialect + Clone, T: Table> Returning<Delete<D, T>> {
    /// Executes the statement and returns the affected rows.
    pub async fn exec(mut self) -> Result<Vec<T>>
    where
        D: SupportsReturning,
        T: Send + Unpin + for<'r> FromRow<'r, <D::DB as Database>::Row>,
        <D::DB as Database>::Arguments: sqlx_core::arguments::IntoArguments<D::DB>,
        for<'c> &'c mut <D::DB as Database>::Connection: Executor<'c, Database = D::DB>,
    {
        let (sql, arguments) = self.inner.render(true)?;
        query_as_with::<D::DB, T, _>(AssertSqlSafe(sql).into_sql_str(), arguments)
            .fetch_all(self.inner.db.pool())
            .await
    }

    /// Executes the statement inside a transaction and returns the affected rows.
    pub async fn exec_in(mut self, tx: &mut Transaction<'_, D>) -> Result<Vec<T>>
    where
        D: SupportsReturning,
        T: Send + Unpin + for<'r> FromRow<'r, <D::DB as Database>::Row>,
        <D::DB as Database>::Arguments: sqlx_core::arguments::IntoArguments<D::DB>,
        for<'c> &'c mut <D::DB as Database>::Connection: Executor<'c, Database = D::DB>,
    {
        let (sql, arguments) = self.inner.render(true)?;
        query_as_with::<D::DB, T, _>(AssertSqlSafe(sql).into_sql_str(), arguments)
            .fetch_all(tx.connection())
            .await
    }
}
